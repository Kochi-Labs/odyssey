//! Linux POSIX ACL xattr format from linux/posix_acl{,_xattr}.h. The
//! effective bits below apply the ACL mask to individual entries. They
//! cannot predict all process permissions (groups, capabilities, mounts).
use std::{collections::BTreeSet, fmt::Write};

const OWNER: u16 = 1;
const USER: u16 = 2;
const GROUP_OBJ: u16 = 4;
const GROUP: u16 = 8;
const MASK: u16 = 16;
const OTHER: u16 = 32;
const VERSION: u32 = 2;
const HEADER: usize = 4;
const ENTRY: usize = 8;
pub(super) const LIMIT: usize = HEADER + 256 * ENTRY;

fn rwx(bits: u16) -> String {
    [(4, 'r'), (2, 'w'), (1, 'x')]
        .into_iter()
        .map(|(bit, ch)| if bits & bit == 0 { '-' } else { ch })
        .collect()
}

pub(super) fn from_mode(mode: u32) -> String {
    let mode = mode as u16;
    format!(
        "Mode bits only\nOwner  {}\nGroup  {}\nOther  {}\n",
        rwx(mode >> 6),
        rwx(mode >> 3),
        rwx(mode)
    )
}

pub(super) fn describe(data: &[u8]) -> Option<String> {
    let bytes = data.strip_prefix(&VERSION.to_le_bytes())?;
    let (records, trailing) = bytes.as_chunks::<ENTRY>();
    if data.len() > LIMIT || !trailing.is_empty() {
        return None;
    }
    let entries = records.iter().map(|e| {
        let tag = u16::from_le_bytes([e[0], e[1]]);
        let bits = u16::from_le_bytes([e[2], e[3]]);
        let id = u32::from_le_bytes([e[4], e[5], e[6], e[7]]);
        (tag, bits, id)
    });

    // Validate the complete ACL and locate the mask before describing access.
    let mut seen = 0;
    let mut last = 0;
    let mut named = BTreeSet::new();
    let mut mask = None;
    for (tag, bits, id) in entries.clone() {
        if tag < last || bits > 7 {
            return None;
        }
        match tag {
            USER | GROUP if id != u32::MAX && named.insert((tag, id)) => {}
            OWNER | GROUP_OBJ | MASK | OTHER if tag > last && id == u32::MAX => {
                if tag == MASK {
                    mask = Some(bits);
                }
            }
            _ => return None,
        }
        last = tag;
        seen |= tag;
    }
    let required = OWNER | GROUP_OBJ | OTHER;
    if seen & required != required || (!named.is_empty() && mask.is_none()) {
        return None;
    }

    let mut text = String::new();
    for (tag, bits, id) in entries {
        let who = match tag {
            OWNER => "Owner".to_owned(),
            USER => format!("User {id}"),
            GROUP_OBJ => "Owning group".to_owned(),
            GROUP => format!("Group {id}"),
            MASK => "Mask".to_owned(),
            OTHER => "Other".to_owned(),
            _ => return None,
        };
        write!(text, "{who}  {}", rwx(bits)).unwrap();
        if matches!(tag, USER | GROUP | GROUP_OBJ)
            && let Some(mask) = mask
        {
            write!(text, "  (effective {})", rwx(bits & mask)).unwrap();
        }
        text.push('\n');
    }
    Some(text)
}
