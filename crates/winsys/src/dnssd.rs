//! Finding services on the local network over DNS-SD (multicast DNS),
//! through Windows' own DNS client (`DnsServiceBrowse`, Windows 10 1809 and
//! later). Going through the DNS Client service means its firewall rules
//! apply: the agent needs no rule of its own.
//!
//! Windows calls back on its own threads, possibly after a browse is
//! canceled, so the callbacks find their browse by number in a table and do
//! nothing once it has gone.

use std::collections::HashMap;
use std::ffi::c_void;
use std::net::Ipv4Addr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::DNS_REQUEST_PENDING;
use windows::Win32::NetworkManagement::Dns::{
    DNS_QUERY_REQUEST_VERSION1, DNS_RECORDW, DNS_SERVICE_BROWSE_REQUEST,
    DNS_SERVICE_BROWSE_REQUEST_0, DNS_SERVICE_CANCEL, DNS_SERVICE_INSTANCE,
    DNS_SERVICE_RESOLVE_REQUEST, DNS_TYPE_A, DNS_TYPE_PTR, DNS_TYPE_SRV, DNS_TYPE_TEXT, DnsFree,
    DnsFreeRecordList, DnsServiceBrowse, DnsServiceBrowseCancel, DnsServiceFreeInstance,
    DnsServiceResolve, DnsServiceResolveCancel,
};
use windows::core::{PCWSTR, PWSTR};

use crate::wide;

/// One service instance found on the network.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Instance {
    /// The full name, e.g. `HP ENVY 7900 [12AB34]._ipp._tcp.local`.
    pub name: String,
    /// The host name, e.g. `HP12AB34.local`, without the final dot.
    pub host: Option<String>,
    pub port: u16,
    pub ipv4: Vec<Ipv4Addr>,
    /// The TXT record's `key=value` pairs (a key alone has an empty value).
    pub txt: Vec<(String, String)>,
}

#[derive(Default)]
struct Found {
    /// Instance names, in the order the network answered.
    names: Vec<String>,
    /// By lower-case name: what SRV and TXT records said.
    instances: HashMap<String, Instance>,
    /// By lower-case host name: IPv4 addresses.
    hosts: HashMap<String, Vec<Ipv4Addr>>,
    /// Set by a resolve callback.
    resolved: Option<Instance>,
    done: bool,
}

static SEARCHES: LazyLock<Mutex<HashMap<usize, Found>>> = LazyLock::new(Default::default);
static NEXT: AtomicUsize = AtomicUsize::new(1);

fn start() -> usize {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if let Ok(mut all) = SEARCHES.lock() {
        all.insert(id, Found::default());
    }
    id
}

fn finish(id: usize) -> Found {
    SEARCHES
        .lock()
        .ok()
        .and_then(|mut all| all.remove(&id))
        .unwrap_or_default()
}

fn with(id: usize, f: impl FnOnce(&mut Found)) {
    if let Ok(mut all) = SEARCHES.lock()
        && let Some(found) = all.get_mut(&id)
    {
        f(found);
    }
}

fn key(name: &str) -> String {
    name.trim_end_matches('.').to_ascii_lowercase()
}

/// # Safety
/// `p` is null or a NUL-terminated wide string.
unsafe fn text(p: PWSTR) -> Option<String> {
    if p.is_null() {
        None
    } else {
        // SAFETY: the caller passes a NUL-terminated string (checked non-null above).
        unsafe { p.to_string() }.ok()
    }
}

fn split_txt(entry: &str) -> (String, String) {
    match entry.split_once('=') {
        Some((k, v)) => (k.to_owned(), v.to_owned()),
        None => (entry.to_owned(), String::new()),
    }
}

/// Files a list of records under the search.
///
/// # Safety
/// `record` is null or the head of a list Windows returned.
unsafe fn collect(found: &mut Found, mut record: *const DNS_RECORDW) {
    // SAFETY: each record is null or one of the list Windows returned, alive until freed below.
    while let Some(r) = unsafe { record.as_ref() } {
        record = r.pNext;
        // SAFETY: Windows' record names are NUL-terminated strings.
        let Some(name) = (unsafe { text(r.pName) }) else {
            continue;
        };
        let name = name.trim_end_matches('.').to_owned();
        match r.wType {
            t if t == DNS_TYPE_PTR.0 => {
                // SAFETY: a PTR record's data is `PTR`, a NUL-terminated name.
                if let Some(instance) = unsafe { text(r.Data.PTR.pNameHost) } {
                    let instance = instance.trim_end_matches('.').to_owned();
                    if !found.names.iter().any(|n| key(n) == key(&instance)) {
                        found.names.push(instance);
                    }
                }
            }
            t if t == DNS_TYPE_SRV.0 => {
                // SAFETY: an SRV record's data is `SRV`.
                let srv = unsafe { r.Data.SRV };
                let entry = found.instances.entry(key(&name)).or_default();
                entry.host =
                    unsafe { text(srv.pNameTarget) }.map(|h| h.trim_end_matches('.').to_owned());
                entry.port = srv.wPort;
            }
            t if t == DNS_TYPE_TEXT.0 => {
                let txt = std::ptr::addr_of!(r.Data.TXT);
                // SAFETY: a TXT record's data is `TXT`, its `dwStringCount`
                // strings laid out from the one-element array onwards.
                let count = unsafe { (*txt).dwStringCount } as usize;
                let strings = unsafe {
                    std::slice::from_raw_parts(
                        std::ptr::addr_of!((*txt).pStringArray).cast::<PWSTR>(),
                        count,
                    )
                };
                let entry = found.instances.entry(key(&name)).or_default();
                entry.txt = strings
                    .iter()
                    // SAFETY: the TXT record's strings are NUL-terminated.
                    .filter_map(|s| unsafe { text(*s) })
                    .filter(|s| !s.is_empty())
                    .map(|s| split_txt(&s))
                    .collect();
            }
            t if t == DNS_TYPE_A.0 => {
                // SAFETY: an A record's data is `A`.
                let address = Ipv4Addr::from(unsafe { r.Data.A.IpAddress }.to_ne_bytes());
                let list = found.hosts.entry(key(&name)).or_default();
                if !list.contains(&address) {
                    list.push(address);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn on_browse(
    _status: u32,
    context: *const c_void,
    records: *const DNS_RECORDW,
) {
    if records.is_null() {
        return;
    }
    // SAFETY: `records` is the list Windows passed, not yet freed.
    with(context as usize, |found| unsafe { collect(found, records) });
    // SAFETY: the caller frees the list Windows passed, once, as DnsServiceBrowse's documentation says.
    unsafe { DnsFree(Some(records.cast()), DnsFreeRecordList) };
}

unsafe extern "system" fn on_resolve(
    _status: u32,
    context: *const c_void,
    instance: *const DNS_SERVICE_INSTANCE,
) {
    // SAFETY: `instance` is null or the instance Windows passed, freed below.
    let resolved = unsafe { instance.as_ref() }.map(|i| {
        let count = i.dwPropertyCount as usize;
        let pairs = |p: *mut PWSTR| {
            if p.is_null() || count == 0 {
                &[][..]
            } else {
                // SAFETY: the instance holds `dwPropertyCount` keys and values.
                unsafe { std::slice::from_raw_parts(p, count) }
            }
        };
        Instance {
            // SAFETY: the instance's strings are null or NUL-terminated.
            name: unsafe { text(i.pszInstanceName) }.unwrap_or_default(),
            host: unsafe { text(i.pszHostName) }.map(|h| h.trim_end_matches('.').to_owned()),
            port: i.wPort,
            // SAFETY: null or a valid address in the instance.
            ipv4: unsafe { i.ip4Address.as_ref() }
                .map(|a| vec![Ipv4Addr::from(a.to_ne_bytes())])
                .unwrap_or_default(),
            txt: pairs(i.keys)
                .iter()
                .zip(pairs(i.values))
                .filter_map(|(k, v)| {
                    Some((
                        // SAFETY: keys and values are null or NUL-terminated.
                        unsafe { text(*k) }?,
                        unsafe { text(*v) }.unwrap_or_default(),
                    ))
                })
                .collect(),
        }
    });
    with(context as usize, |found| {
        found.resolved = resolved;
        found.done = true;
    });
    if !instance.is_null() {
        // SAFETY: freed once, as DnsServiceResolve's documentation says.
        unsafe { DnsServiceFreeInstance(instance) };
    }
}

/// Lists the instances of `service` (e.g. `_ipp._tcp`) that answer within
/// `wait`. Instances whose host and port did not come with the answer are
/// asked for them, each for up to `wait` again.
pub fn browse(service: &str, wait: Duration) -> std::io::Result<Vec<Instance>> {
    let query = wide(&format!("{service}.local"));
    let id = start();
    let request = DNS_SERVICE_BROWSE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1.0,
        InterfaceIndex: 0,
        QueryName: PCWSTR(query.as_ptr()),
        Anonymous: DNS_SERVICE_BROWSE_REQUEST_0 {
            pBrowseCallback: Some(on_browse),
        },
        pQueryContext: id as *mut c_void,
    };
    let mut cancel = DNS_SERVICE_CANCEL::default();
    // SAFETY: `request` and the query name it points to outlive the browse, which is canceled below.
    let status = unsafe { DnsServiceBrowse(&request, &mut cancel) };
    if status != DNS_REQUEST_PENDING {
        finish(id);
        return Err(std::io::Error::from_raw_os_error(status));
    }
    std::thread::sleep(wait);
    // SAFETY: `cancel` came from the DnsServiceBrowse call that returned DNS_REQUEST_PENDING.
    unsafe { DnsServiceBrowseCancel(&cancel) };
    let found = finish(id);

    let mut instances = Vec::new();
    for name in &found.names {
        let mut instance = found.instances.get(&key(name)).cloned().unwrap_or_default();
        instance.name = name.clone();
        if instance.host.is_none() || instance.port == 0 {
            match resolve(name, wait) {
                Some(resolved) => {
                    instance = Instance {
                        name: name.clone(),
                        ..resolved
                    }
                }
                None => continue,
            }
        }
        if instance.ipv4.is_empty()
            && let Some(host) = &instance.host
        {
            instance.ipv4 = found.hosts.get(&key(host)).cloned().unwrap_or_default();
        }
        instances.push(instance);
    }
    Ok(instances)
}

/// Asks for one instance's host, port and TXT record.
fn resolve(name: &str, wait: Duration) -> Option<Instance> {
    let mut query = wide(name);
    let id = start();
    let request = DNS_SERVICE_RESOLVE_REQUEST {
        Version: DNS_QUERY_REQUEST_VERSION1.0,
        InterfaceIndex: 0,
        QueryName: PWSTR(query.as_mut_ptr()),
        pResolveCompletionCallback: Some(on_resolve),
        pQueryContext: id as *mut c_void,
    };
    let mut cancel = DNS_SERVICE_CANCEL::default();
    // SAFETY: `request` and its query name outlive the resolve, which ends or is canceled below.
    if unsafe { DnsServiceResolve(&request, &mut cancel) } != DNS_REQUEST_PENDING {
        finish(id);
        return None;
    }
    let deadline = Instant::now() + wait;
    loop {
        let mut done = false;
        with(id, |found| done = found.done);
        if done || Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let found = finish(id);
    if !found.done {
        // SAFETY: `cancel` came from the DnsServiceResolve call that returned DNS_REQUEST_PENDING.
        unsafe { DnsServiceResolveCancel(&cancel) };
    }
    found.resolved.filter(|i| i.host.is_some() && i.port != 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_txt_entries() {
        assert_eq!(split_txt("rp=ipp/print"), ("rp".into(), "ipp/print".into()));
        assert_eq!(split_txt("Color=T"), ("Color".into(), "T".into()));
        assert_eq!(split_txt("air"), ("air".into(), String::new()));
        assert_eq!(split_txt("a=b=c"), ("a".into(), "b=c".into()));
    }

    #[test]
    fn names_compare_without_case_or_final_dot() {
        assert_eq!(key("Printer._IPP._tcp.local."), "printer._ipp._tcp.local");
    }
}
