use crate::{IppError, tag};

/// An attribute value. Tags this client does not interpret are kept as bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Integer(i32),
    Boolean(bool),
    Text(String),
    /// x, y, units (3 = dots per inch, 4 = dots per centimetre).
    Resolution(i32, i32, u8),
    Range(i32, i32),
    /// An out-of-band value (no-value, unknown, unsupported...): the tag says which.
    OutOfBand,
    Bytes(Vec<u8>),
}

impl Value {
    pub fn as_int(&self) -> Option<i32> {
        match self {
            Self::Integer(v) => Some(*v),
            _ => None,
        }
    }
    pub fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(v) => Some(v),
            _ => None,
        }
    }
}

/// One attribute with all its values (a set repeats them).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attribute {
    pub tag: u8,
    pub name: String,
    pub values: Vec<Value>,
}

impl Attribute {
    pub fn new(tag: u8, name: &str, value: Value) -> Self {
        Self {
            tag,
            name: name.to_owned(),
            values: vec![value],
        }
    }
    pub fn text(tag: u8, name: &str, value: &str) -> Self {
        Self::new(tag, name, Value::Text(value.to_owned()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub tag: u8,
    pub attributes: Vec<Attribute>,
}

/// An IPP request or response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    /// The operation of a request, or the status of a response.
    pub code: u16,
    pub request_id: u32,
    pub groups: Vec<Group>,
    /// Whatever follows the attributes: the document, in a request.
    pub data: Vec<u8>,
}

impl Message {
    /// The first attribute of this name in a group with this tag.
    pub fn attribute(&self, group: u8, name: &str) -> Option<&Attribute> {
        self.groups
            .iter()
            .filter(|g| g.tag == group)
            .flat_map(|g| &g.attributes)
            .find(|a| a.name == name)
    }
    pub fn values(&self, group: u8, name: &str) -> &[Value] {
        self.attribute(group, name).map_or(&[], |a| &a.values)
    }
    pub fn int(&self, group: u8, name: &str) -> Option<i32> {
        self.values(group, name).first().and_then(Value::as_int)
    }
    pub fn text(&self, group: u8, name: &str) -> Option<&str> {
        self.values(group, name).first().and_then(Value::as_text)
    }
    pub fn texts(&self, group: u8, name: &str) -> Vec<&str> {
        self.values(group, name)
            .iter()
            .filter_map(Value::as_text)
            .collect()
    }
}

const INTEGER_TAGS: [u8; 2] = [tag::INTEGER, tag::ENUM];
/// Character-string tags (RFC 8010 3.9: 0x40 to 0x5F), decoded as UTF-8.
fn is_text(t: u8) -> bool {
    (0x40..=0x5F).contains(&t)
}

/// Encodes a message as IPP 2.0.
pub fn encode(message: &Message) -> Vec<u8> {
    let mut out = Vec::with_capacity(256 + message.data.len());
    out.extend_from_slice(&[2, 0]);
    out.extend_from_slice(&message.code.to_be_bytes());
    out.extend_from_slice(&message.request_id.to_be_bytes());
    for group in &message.groups {
        out.push(group.tag);
        for attribute in &group.attributes {
            for (index, value) in attribute.values.iter().enumerate() {
                let name = if index == 0 {
                    attribute.name.as_bytes()
                } else {
                    &[]
                };
                let bytes = match value {
                    Value::Integer(v) => v.to_be_bytes().to_vec(),
                    Value::Boolean(v) => vec![u8::from(*v)],
                    Value::Text(v) => v.as_bytes().to_vec(),
                    Value::Resolution(x, y, units) => {
                        [&x.to_be_bytes()[..], &y.to_be_bytes(), &[*units]].concat()
                    }
                    Value::Range(lo, hi) => [lo.to_be_bytes(), hi.to_be_bytes()].concat(),
                    Value::OutOfBand => Vec::new(),
                    Value::Bytes(v) => v.clone(),
                };
                out.push(attribute.tag);
                out.extend_from_slice(&(name.len() as u16).to_be_bytes());
                out.extend_from_slice(name);
                out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
                out.extend_from_slice(&bytes);
            }
        }
    }
    out.push(tag::END);
    out.extend_from_slice(&message.data);
    out
}

/// Decodes an IPP request or response.
pub fn decode(bytes: &[u8]) -> Result<Message, IppError> {
    let short = || IppError::Malformed("the message is cut short".into());
    if bytes.len() < 9 {
        return Err(IppError::Malformed("the message is too short".into()));
    }
    let code = u16::from_be_bytes([bytes[2], bytes[3]]);
    let request_id = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    let mut groups: Vec<Group> = Vec::new();
    let mut at = 8;
    loop {
        let t = *bytes
            .get(at)
            .ok_or_else(|| IppError::Malformed("the attributes never end".into()))?;
        at += 1;
        if t == tag::END {
            break;
        }
        if t < 0x10 {
            groups.push(Group {
                tag: t,
                attributes: Vec::new(),
            });
            continue;
        }
        let read_u16 = |at: usize| {
            bytes
                .get(at..at + 2)
                .map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
        };
        let name_length = read_u16(at).ok_or_else(short)?;
        at += 2;
        let name = bytes.get(at..at + name_length).ok_or_else(short)?;
        at += name_length;
        let value_length = read_u16(at).ok_or_else(short)?;
        at += 2;
        let raw = bytes.get(at..at + value_length).ok_or_else(short)?;
        at += value_length;
        let value = match t {
            _ if INTEGER_TAGS.contains(&t) && raw.len() == 4 => {
                Value::Integer(i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]))
            }
            tag::BOOLEAN if raw.len() == 1 => Value::Boolean(raw[0] == 1),
            tag::RESOLUTION if raw.len() == 9 => Value::Resolution(
                i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]),
                i32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]),
                raw[8],
            ),
            tag::RANGE if raw.len() == 8 => Value::Range(
                i32::from_be_bytes([raw[0], raw[1], raw[2], raw[3]]),
                i32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]),
            ),
            0x10..=0x1F => Value::OutOfBand,
            _ if is_text(t) => Value::Text(String::from_utf8_lossy(raw).into_owned()),
            _ => Value::Bytes(raw.to_vec()),
        };
        let group = groups
            .last_mut()
            .ok_or_else(|| IppError::Malformed("an attribute comes before any group".into()))?;
        if name.is_empty() {
            // An additional value of the attribute before it (a set).
            let last = group
                .attributes
                .last_mut()
                .ok_or_else(|| IppError::Malformed("a value has no attribute".into()))?;
            last.values.push(value);
        } else {
            group.attributes.push(Attribute {
                tag: t,
                name: String::from_utf8_lossy(name).into_owned(),
                values: vec![value],
            });
        }
    }
    Ok(Message {
        code,
        request_id,
        groups,
        data: bytes[at..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_sets_resolutions_and_data() {
        let message = Message {
            code: 0x0002,
            request_id: 7,
            groups: vec![
                Group {
                    tag: tag::OPERATION,
                    attributes: vec![Attribute::text(tag::CHARSET, "attributes-charset", "utf-8")],
                },
                Group {
                    tag: tag::PRINTER,
                    attributes: vec![
                        Attribute {
                            tag: tag::MIME_TYPE,
                            name: "document-format-supported".into(),
                            values: vec![
                                Value::Text("image/urf".into()),
                                Value::Text("image/pwg-raster".into()),
                            ],
                        },
                        Attribute::new(
                            tag::RESOLUTION,
                            "printer-resolution-default",
                            Value::Resolution(300, 300, 3),
                        ),
                        Attribute::new(tag::RANGE, "copies-supported", Value::Range(1, 99)),
                        Attribute::new(tag::BOOLEAN, "color-supported", Value::Boolean(false)),
                        Attribute::new(tag::ENUM, "printer-state", Value::Integer(3)),
                    ],
                },
            ],
            data: b"%PDF-1.7".to_vec(),
        };
        let decoded = decode(&encode(&message)).unwrap();
        assert_eq!(decoded, message);
        assert_eq!(
            decoded.texts(tag::PRINTER, "document-format-supported"),
            ["image/urf", "image/pwg-raster"]
        );
    }

    #[test]
    fn matches_the_typescript_encoding() {
        // encodeRequest(0x0009, 1, [[0x47, "attributes-charset", "utf-8"], [0x21, "job-id", 5]]) in ipp.ts
        let message = Message {
            code: 0x0009,
            request_id: 1,
            groups: vec![Group {
                tag: tag::OPERATION,
                attributes: vec![
                    Attribute::text(tag::CHARSET, "attributes-charset", "utf-8"),
                    Attribute::new(tag::INTEGER, "job-id", Value::Integer(5)),
                ],
            }],
            data: vec![],
        };
        let mut expected = vec![2, 0, 0, 9, 0, 0, 0, 1, 1];
        expected.extend_from_slice(&[0x47, 0, 18]);
        expected.extend_from_slice(b"attributes-charset");
        expected.extend_from_slice(&[0, 5]);
        expected.extend_from_slice(b"utf-8");
        expected.extend_from_slice(&[0x21, 0, 6]);
        expected.extend_from_slice(b"job-id");
        expected.extend_from_slice(&[0, 4, 0, 0, 0, 5, 3]);
        assert_eq!(encode(&message), expected);
    }

    #[test]
    fn refuses_truncated_messages() {
        let mut bytes = encode(&Message {
            code: 0,
            request_id: 1,
            groups: vec![Group {
                tag: tag::OPERATION,
                attributes: vec![Attribute::text(tag::CHARSET, "attributes-charset", "utf-8")],
            }],
            data: vec![],
        });
        bytes.truncate(bytes.len() - 4);
        assert!(matches!(decode(&bytes), Err(IppError::Malformed(_))));
    }
}
