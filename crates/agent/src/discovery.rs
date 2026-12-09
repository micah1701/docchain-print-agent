//! Finding IPP printers on the local network: what they advertise over
//! DNS-SD (`_ipp._tcp` and `_ipps._tcp`), turned into addresses the agent
//! can print to.

use std::time::Duration;

use docchain_ipc::NetworkPrinter;

/// One advertisement, as the network gave it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Advert {
    /// The full instance name, e.g. `HP ENVY 7900 [12AB34]._ipp._tcp.local`.
    pub name: String,
    /// Advertised as `_ipps._tcp` (IPP over TLS).
    pub secure: bool,
    pub host: Option<String>,
    pub port: u16,
    pub ipv4: Vec<String>,
    pub txt: Vec<(String, String)>,
}

impl Advert {
    fn txt(&self, key: &str) -> Option<&str> {
        self.txt
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.trim())
            .filter(|v| !v.is_empty())
    }

    /// The instance's own name, without `._ipp._tcp.local`.
    fn label(&self) -> &str {
        let lower = self.name.to_ascii_lowercase();
        for suffix in ["._ipps._tcp.local", "._ipp._tcp.local"] {
            if lower.ends_with(suffix) {
                return &self.name[..self.name.len() - suffix.len()];
            }
        }
        &self.name
    }

    fn uri(&self, host: &str) -> String {
        let scheme = if self.secure { "ipps" } else { "ipp" };
        let port = if self.port == 631 {
            String::new()
        } else {
            format!(":{}", self.port)
        };
        let path = self
            .txt("rp")
            .unwrap_or("ipp/print")
            .trim_start_matches('/');
        format!("{scheme}://{host}{port}/{path}")
    }
}

/// One printer per name, by its ipps:// advertisement when it has one, in
/// name order, addressed by IP when it gave one. Advertisements without a
/// host or port are left out.
pub fn printers(adverts: &[Advert]) -> Vec<NetworkPrinter> {
    let mut chosen: Vec<&Advert> = Vec::new();
    for advert in adverts.iter().filter(|a| a.host.is_some() && a.port != 0) {
        match chosen
            .iter_mut()
            .find(|c| c.label().eq_ignore_ascii_case(advert.label()))
        {
            Some(existing) => {
                if advert.secure && !existing.secure {
                    *existing = advert;
                }
            }
            None => chosen.push(advert),
        }
    }
    let mut found: Vec<NetworkPrinter> = chosen
        .into_iter()
        .map(|a| {
            // Both advertisements name the same host; take the other's TXT
            // details when this one lacks them.
            let twin = adverts
                .iter()
                .find(|b| b.secure != a.secure && b.label().eq_ignore_ascii_case(a.label()));
            let txt = |key| a.txt(key).or_else(|| twin.and_then(|t| t.txt(key)));
            let host = a.host.clone().unwrap_or_default();
            // By its IP address: Windows does not resolve `.local` names
            // for ordinary lookups everywhere.
            let target = a.ipv4.first().unwrap_or(&host);
            NetworkPrinter {
                name: a.label().to_owned(),
                make_model: txt("ty").map(str::to_owned),
                location: txt("note").map(str::to_owned),
                address: a.ipv4.first().cloned(),
                uri: a.uri(target),
                accept_invalid_certs: a.secure,
                color: txt("Color").map(|c| c.eq_ignore_ascii_case("T")),
                host,
            }
        })
        .collect();
    found.sort_by_key(|p| p.name.to_lowercase());
    found
}

/// Looks for IPP printers for `wait`.
#[cfg(windows)]
pub async fn discover(wait: Duration) -> Result<Vec<NetworkPrinter>, String> {
    let browse = |service: &'static str, secure: bool| {
        tokio::task::spawn_blocking(move || {
            docchain_winsys::dnssd::browse(service, wait).map(|found| {
                found
                    .into_iter()
                    .map(|i| Advert {
                        name: i.name,
                        secure,
                        host: i.host,
                        port: i.port,
                        ipv4: i.ipv4.iter().map(ToString::to_string).collect(),
                        txt: i.txt,
                    })
                    .collect::<Vec<_>>()
            })
        })
    };
    let (plain, secure) = tokio::join!(browse("_ipp._tcp", false), browse("_ipps._tcp", true));
    let mut adverts = Vec::new();
    for found in [plain, secure] {
        match found {
            Ok(Ok(found)) => adverts.extend(found),
            Ok(Err(e)) => return Err(format!("Could not look for printers on the network: {e}")),
            Err(e) => return Err(format!("Looking for printers stopped: {e}")),
        }
    }
    Ok(printers(&adverts))
}

#[cfg(not(windows))]
pub async fn discover(_wait: Duration) -> Result<Vec<NetworkPrinter>, String> {
    Err("Looking for printers on the network works on Windows only, for now".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn advert(name: &str, secure: bool, port: u16, txt: &[(&str, &str)]) -> Advert {
        Advert {
            name: name.into(),
            secure,
            host: Some("HP12AB34.local".into()),
            port,
            ipv4: vec!["10.0.0.169".into()],
            txt: txt
                .iter()
                .map(|(k, v)| ((*k).into(), (*v).into()))
                .collect(),
        }
    }

    #[test]
    fn prefers_ipps_and_keeps_the_details() {
        let found = printers(&[
            advert(
                "HP ENVY [12AB34]._ipp._tcp.local",
                false,
                631,
                &[
                    ("rp", "ipp/print"),
                    ("ty", "HP ENVY Inspire 7900"),
                    ("Color", "T"),
                    ("note", "Office"),
                ],
            ),
            advert(
                "HP ENVY [12AB34]._ipps._tcp.local",
                true,
                443,
                &[("rp", "ipp/print")],
            ),
        ]);
        assert_eq!(
            found,
            vec![NetworkPrinter {
                name: "HP ENVY [12AB34]".into(),
                make_model: Some("HP ENVY Inspire 7900".into()),
                location: Some("Office".into()),
                host: "HP12AB34.local".into(),
                address: Some("10.0.0.169".into()),
                uri: "ipps://10.0.0.169:443/ipp/print".into(),
                accept_invalid_certs: true,
                color: Some(true),
            }]
        );
    }

    #[test]
    fn builds_plain_addresses_and_sorts_by_name() {
        let mut lone = advert(
            "Zebra._ipp._tcp.local",
            false,
            631,
            &[("rp", "/printers/z")],
        );
        lone.host = Some("zebra.local".into());
        lone.ipv4.clear();
        let found = printers(&[
            lone,
            advert("Brother._ipp._tcp.local", false, 8631, &[("Color", "F")]),
        ]);
        assert_eq!(found[0].name, "Brother");
        assert_eq!(found[0].uri, "ipp://10.0.0.169:8631/ipp/print");
        assert_eq!(found[0].color, Some(false));
        assert!(!found[0].accept_invalid_certs);
        assert_eq!(found[1].uri, "ipp://zebra.local/printers/z");
    }

    #[test]
    fn leaves_out_printers_without_a_host() {
        let mut nowhere = advert("Ghost._ipp._tcp.local", false, 631, &[]);
        nowhere.host = None;
        assert!(printers(&[nowhere]).is_empty());
    }
}
