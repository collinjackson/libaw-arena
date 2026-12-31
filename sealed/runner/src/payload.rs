//! The bot packed inside this program. A sealed bot is one file that never touches a disk and can't
//! read itself, so `author` (../author) adds the bot to a copy of the runner as one more read-only
//! segment, and the kernel maps it with the program. It takes over the header of the note below.
//!
//! The segment: the 16 bytes of MAGIC, a u32 (little-endian) length, that many bytes of JSON
//! `{"kind": "wasm", "main": NAME, "files": [{"name", "at", "size"}]}`, then the files;
//! `at` counts from the end of the JSON.
use serde_json::Value;
use std::collections::BTreeMap;

pub const MAGIC: &[u8; 16] = b"arena-sealed-bot";

/// Kept so that the program has a PT_NOTE header for `author` to use.
#[repr(C, align(4))]
pub struct Note([u32; 3], [u8; 8], [u8; 4]);
#[used]
#[cfg_attr(target_os = "linux", link_section = ".note.arena-bot")]
pub static NOTE: Note = Note([8, 4, 1], *b"arenabot", [0; 4]);

pub struct Packed {
    pub kind: String,
    pub main: String,
    pub files: BTreeMap<String, &'static [u8]>,
}

pub fn read(b: &'static [u8]) -> Option<Packed> {
    let rest = b.strip_prefix(MAGIC)?;
    let n = u32::from_le_bytes(rest.get(..4)?.try_into().ok()?) as usize;
    let head: Value = serde_json::from_slice(rest.get(4..4 + n)?).ok()?;
    let body = &rest[4 + n..];
    let mut files = BTreeMap::new();
    for f in head["files"].as_array()? {
        let (at, size) = (f["at"].as_u64()? as usize, f["size"].as_u64()? as usize);
        files.insert(f["name"].as_str()?.to_string(), body.get(at..at.checked_add(size)?)?);
    }
    Some(Packed { kind: head["kind"].as_str()?.into(), main: head["main"].as_str()?.into(), files })
}

/// The bot packed in the running program, if there is one.
#[cfg(target_os = "linux")]
pub fn own() -> Option<Packed> {
    unsafe extern "C" fn visit(i: *mut libc::dl_phdr_info, _: libc::size_t, out: *mut libc::c_void) -> libc::c_int {
        let i = &*i;
        for k in 0..i.dlpi_phnum as usize {
            let p = &*i.dlpi_phdr.add(k);
            if p.p_type == libc::PT_LOAD && p.p_flags == libc::PF_R && p.p_memsz as usize > MAGIC.len() {
                let b = std::slice::from_raw_parts((i.dlpi_addr + p.p_vaddr) as *const u8, p.p_memsz as usize);
                if b.starts_with(MAGIC) {
                    *(out as *mut Option<&'static [u8]>) = Some(b);
                    return 1;
                }
            }
        }
        1 // the first entry is the program itself
    }
    let mut found: Option<&'static [u8]> = None;
    unsafe { libc::dl_iterate_phdr(Some(visit), &mut found as *mut _ as *mut libc::c_void) };
    read(found?)
}

#[cfg(not(target_os = "linux"))]
pub fn own() -> Option<Packed> {
    None
}
