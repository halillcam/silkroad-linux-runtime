use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

pub(crate) const DOS_MAGIC: &[u8; 2] = b"MZ";
pub(crate) const PE_SIGNATURE: &[u8; 4] = b"PE\0\0";
pub(crate) const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
pub(crate) const IMAGE_FILE_DLL: u16 = 0x2000;
pub(crate) const PE32_MAGIC: u16 = 0x010B;
pub(crate) const PE32_PLUS_MAGIC: u16 = 0x020B;
const RT_VERSION: u32 = 16;
const RESOURCE_DATA_DIR_INDEX: usize = 2;
pub(crate) const MAX_SECTIONS: usize = 256;
const MAX_DIR_ENTRIES: usize = 256;
const MAX_VERSION_RESOURCE_SIZE: usize = 64 * 1024;

/// Subset of Windows `VS_VERSION_INFO` string fields relevant for bot/client detection.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PeVersionInfo {
    pub company_name: Option<String>,
    pub file_description: Option<String>,
    pub internal_name: Option<String>,
    pub original_filename: Option<String>,
    pub product_name: Option<String>,
    pub comments: Option<String>,
}

impl PeVersionInfo {
    /// Returns `(field_name, value)` pairs for all populated metadata fields.
    pub fn populated_fields(&self) -> Vec<(&'static str, &str)> {
        let mut out = Vec::with_capacity(6);
        if let Some(v) = self.file_description.as_deref() {
            out.push(("FileDescription", v));
        }
        if let Some(v) = self.product_name.as_deref() {
            out.push(("ProductName", v));
        }
        if let Some(v) = self.original_filename.as_deref() {
            out.push(("OriginalFilename", v));
        }
        if let Some(v) = self.internal_name.as_deref() {
            out.push(("InternalName", v));
        }
        if let Some(v) = self.company_name.as_deref() {
            out.push(("CompanyName", v));
        }
        if let Some(v) = self.comments.as_deref() {
            out.push(("Comments", v));
        }
        out
    }

    fn set_field(&mut self, key: &str, value: String) {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return;
        }
        let target = match key {
            "CompanyName" => &mut self.company_name,
            "FileDescription" => &mut self.file_description,
            "InternalName" => &mut self.internal_name,
            "OriginalFilename" => &mut self.original_filename,
            "ProductName" => &mut self.product_name,
            "Comments" => &mut self.comments,
            _ => return,
        };
        if target.is_none() {
            *target = Some(trimmed.to_string());
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct SectionHeader {
    pub(crate) name: [u8; 8],
    pub(crate) virtual_size: u32,
    pub(crate) virtual_address: u32,
    pub(crate) size_of_raw_data: u32,
    pub(crate) pointer_to_raw_data: u32,
}

impl SectionHeader {
    pub(crate) fn name_str(&self) -> String {
        let end = self
            .name
            .iter()
            .position(|&b| b == 0)
            .unwrap_or(self.name.len());
        String::from_utf8_lossy(&self.name[..end]).into_owned()
    }

    pub(crate) fn rva_to_offset(self, rva: u32) -> Option<u64> {
        let span = self.virtual_size.max(self.size_of_raw_data);
        let end = self.virtual_address.checked_add(span)?;
        if rva < self.virtual_address || rva >= end {
            return None;
        }
        let delta = rva - self.virtual_address;
        if delta >= self.size_of_raw_data {
            return None;
        }
        u64::from(self.pointer_to_raw_data).checked_add(u64::from(delta))
    }
}

/// Returns `true` if `path` is a valid 32-bit x86 Windows DLL (`PE32` + `IMAGE_FILE_DLL`).
pub fn is_pe32_dll(path: &Path) -> bool {
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let file_len = meta.len();

    let Some(dos_header) = read_bytes(&mut file, file_len, 0, 64) else {
        return false;
    };
    if &dos_header[0..2] != DOS_MAGIC {
        return false;
    }
    let Some(lfanew) = read_u32_le(&dos_header, 0x3C) else {
        return false;
    };
    let e_lfanew = u64::from(lfanew);
    if e_lfanew < 64 {
        return false;
    }

    let Some(pe_sig) = read_bytes(&mut file, file_len, e_lfanew, 4) else {
        return false;
    };
    if pe_sig.as_slice() != PE_SIGNATURE {
        return false;
    }

    let Some(coff_off) = e_lfanew.checked_add(4) else {
        return false;
    };
    let Some(coff) = read_bytes(&mut file, file_len, coff_off, 20) else {
        return false;
    };
    let Some(machine) = read_u16_le(&coff, 0) else {
        return false;
    };
    let Some(size_of_opt_header) = read_u16_le(&coff, 16) else {
        return false;
    };
    let Some(characteristics) = read_u16_le(&coff, 18) else {
        return false;
    };
    if machine != IMAGE_FILE_MACHINE_I386
        || (characteristics & IMAGE_FILE_DLL) == 0
        || size_of_opt_header < 2
    {
        return false;
    }

    let Some(opt_off) = coff_off.checked_add(20) else {
        return false;
    };
    let Some(magic_bytes) = read_bytes(&mut file, file_len, opt_off, 2) else {
        return false;
    };
    read_u16_le(&magic_bytes, 0) == Some(PE32_MAGIC)
}

/// Reads bounded `VS_VERSION_INFO` metadata from a PE32/PE32+ file without loading the full binary.
/// Returns `None` if the file cannot be read, is not a valid PE, or has no version resource.
pub fn read_pe_version_info(path: &Path) -> Option<PeVersionInfo> {
    let mut file = File::open(path).ok()?;
    let file_len = file.metadata().ok()?.len();

    let dos_header = read_bytes(&mut file, file_len, 0, 64)?;
    if &dos_header[0..2] != DOS_MAGIC {
        return None;
    }
    let e_lfanew = u64::from(read_u32_le(&dos_header, 0x3C)?);
    if e_lfanew < 64 {
        return None;
    }

    let pe_sig = read_bytes(&mut file, file_len, e_lfanew, 4)?;
    if pe_sig.as_slice() != PE_SIGNATURE {
        return None;
    }

    let coff = read_bytes(&mut file, file_len, e_lfanew.checked_add(4)?, 20)?;
    let num_sections = usize::from(read_u16_le(&coff, 2)?);
    let size_of_opt_header = usize::from(read_u16_le(&coff, 16)?);
    if num_sections == 0 || num_sections > MAX_SECTIONS || size_of_opt_header < 120 {
        return None;
    }

    let opt_offset = e_lfanew.checked_add(24)?;
    let opt = read_bytes(&mut file, file_len, opt_offset, size_of_opt_header.min(256))?;
    let opt_magic = read_u16_le(&opt, 0)?;
    let (rva_count_offset, data_dir_offset) = match opt_magic {
        PE32_MAGIC => (92usize, 96usize),
        PE32_PLUS_MAGIC => (108usize, 112usize),
        _ => return None,
    };

    let num_rva_and_sizes = read_u32_le(&opt, rva_count_offset)? as usize;
    if num_rva_and_sizes <= RESOURCE_DATA_DIR_INDEX {
        return None;
    }
    let res_entry_offset = data_dir_offset + RESOURCE_DATA_DIR_INDEX * 8;
    let res_rva = read_u32_le(&opt, res_entry_offset)?;
    let res_size = read_u32_le(&opt, res_entry_offset + 4)?;
    if res_rva == 0 || res_size == 0 {
        return None;
    }

    let section_table_offset = opt_offset.checked_add(size_of_opt_header as u64)?;
    let section_bytes = read_bytes(&mut file, file_len, section_table_offset, num_sections * 40)?;
    let mut sections = Vec::with_capacity(num_sections);
    for i in 0..num_sections {
        let base = i * 40;
        let mut name = [0u8; 8];
        name.copy_from_slice(&section_bytes[base..base + 8]);
        sections.push(SectionHeader {
            name,
            virtual_size: read_u32_le(&section_bytes, base + 8)?,
            virtual_address: read_u32_le(&section_bytes, base + 12)?,
            size_of_raw_data: read_u32_le(&section_bytes, base + 16)?,
            pointer_to_raw_data: read_u32_le(&section_bytes, base + 20)?,
        });
    }

    let (data_rva, data_size) =
        find_version_data_entry(&mut file, file_len, &sections, res_rva)?;
    let size = usize::try_from(data_size).ok()?;
    if size == 0 || size > MAX_VERSION_RESOURCE_SIZE {
        return None;
    }

    let raw_offset = rva_to_offset(&sections, data_rva)?;
    let raw_version = read_bytes(&mut file, file_len, raw_offset, size)?;
    parse_vs_version_info(&raw_version)
}

fn find_version_data_entry(
    file: &mut File,
    file_len: u64,
    sections: &[SectionHeader],
    res_root_rva: u32,
) -> Option<(u32, u32)> {
    // Level 0: resource types -> RT_VERSION (16).
    let type_entries = read_resource_dir_entries(file, file_len, sections, res_root_rva)?;
    let (_, type_offset) = type_entries
        .into_iter()
        .find(|(id, off)| *id == RT_VERSION && (*off & 0x8000_0000) != 0)?;

    // Level 1: resource name/ID -> prefer ID 1, otherwise first subdirectory.
    let name_dir_rva = res_root_rva.checked_add(type_offset & 0x7FFF_FFFF)?;
    let name_entries = read_resource_dir_entries(file, file_len, sections, name_dir_rva)?;
    let (_, name_offset) = name_entries
        .iter()
        .copied()
        .find(|(id, off)| *id == 1 && (*off & 0x8000_0000) != 0)
        .or_else(|| {
            name_entries
                .into_iter()
                .find(|(_, off)| (*off & 0x8000_0000) != 0)
        })?;

    // Level 2: language -> first leaf data entry.
    let lang_dir_rva = res_root_rva.checked_add(name_offset & 0x7FFF_FFFF)?;
    let lang_entries = read_resource_dir_entries(file, file_len, sections, lang_dir_rva)?;
    let (_, data_entry_rel) = lang_entries
        .into_iter()
        .find(|(_, off)| (*off & 0x8000_0000) == 0)?;

    let data_entry_rva = res_root_rva.checked_add(data_entry_rel)?;
    let data_entry_offset = rva_to_offset(sections, data_entry_rva)?;
    let data_entry = read_bytes(file, file_len, data_entry_offset, 16)?;
    let data_rva = read_u32_le(&data_entry, 0)?;
    let data_size = read_u32_le(&data_entry, 4)?;
    Some((data_rva, data_size))
}

fn read_resource_dir_entries(
    file: &mut File,
    file_len: u64,
    sections: &[SectionHeader],
    dir_rva: u32,
) -> Option<Vec<(u32, u32)>> {
    let dir_offset = rva_to_offset(sections, dir_rva)?;
    let header = read_bytes(file, file_len, dir_offset, 16)?;
    let named_count = usize::from(read_u16_le(&header, 12)?);
    let id_count = usize::from(read_u16_le(&header, 14)?);
    let total = named_count.checked_add(id_count)?.min(MAX_DIR_ENTRIES);
    if total == 0 {
        return None;
    }

    let entries_offset = dir_offset.checked_add(16)?;
    let raw = read_bytes(file, file_len, entries_offset, total * 8)?;
    let mut entries = Vec::with_capacity(total);
    for i in 0..total {
        let base = i * 8;
        entries.push((read_u32_le(&raw, base)?, read_u32_le(&raw, base + 4)?));
    }
    Some(entries)
}

pub(crate) fn rva_to_offset(sections: &[SectionHeader], rva: u32) -> Option<u64> {
    sections.iter().find_map(|s| s.rva_to_offset(rva))
}

pub(crate) fn read_bytes(file: &mut File, file_len: u64, offset: u64, len: usize) -> Option<Vec<u8>> {
    let end = offset.checked_add(u64::try_from(len).ok()?)?;
    if end > file_len {
        return None;
    }
    file.seek(SeekFrom::Start(offset)).ok()?;
    let mut buf = vec![0u8; len];
    file.read_exact(&mut buf).ok()?;
    Some(buf)
}

pub(crate) fn read_u16_le(bytes: &[u8], offset: usize) -> Option<u16> {
    let slice = bytes.get(offset..offset + 2)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

pub(crate) fn read_u32_le(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn align4(offset: usize) -> usize {
    (offset + 3) & !3
}

struct VersionNode<'a> {
    key: String,
    value_type: u16,
    value_len: u16,
    value_bytes: &'a [u8],
    children_offset: usize,
    end: usize,
}

fn parse_version_node(data: &[u8], start: usize) -> Option<VersionNode<'_>> {
    let w_length = usize::from(read_u16_le(data, start)?);
    let value_len = read_u16_le(data, start + 2)?;
    let value_type = read_u16_le(data, start + 4)?;
    if w_length < 6 {
        return None;
    }
    let end = start.checked_add(w_length)?.min(data.len());
    if end < start + 6 {
        return None;
    }

    let (key, after_key) = read_utf16z(data, start + 6, end)?;
    let value_start = align4(after_key).min(end);
    let raw_value_size = if value_type == 1 {
        usize::from(value_len).checked_mul(2)?
    } else {
        usize::from(value_len)
    };
    let value_end = value_start.checked_add(raw_value_size)?.min(end);
    let value_bytes = data.get(value_start..value_end)?;
    let children_offset = align4(value_end).min(end);

    Some(VersionNode {
        key,
        value_type,
        value_len,
        value_bytes,
        children_offset,
        end,
    })
}

fn read_utf16z(data: &[u8], start: usize, limit: usize) -> Option<(String, usize)> {
    let mut units = Vec::new();
    let mut pos = start;
    while pos + 2 <= limit {
        let unit = u16::from_le_bytes([data[pos], data[pos + 1]]);
        pos += 2;
        if unit == 0 {
            return Some((String::from_utf16_lossy(&units), pos));
        }
        units.push(unit);
    }
    Some((String::from_utf16_lossy(&units), pos))
}

/// Parses a `VS_VERSION_INFO` byte blob into structured metadata.
pub fn parse_vs_version_info(data: &[u8]) -> Option<PeVersionInfo> {
    let root = parse_version_node(data, 0)?;
    if root.key != "VS_VERSION_INFO" {
        return None;
    }

    let mut info = PeVersionInfo::default();
    let mut pos = root.children_offset;
    while pos + 6 <= root.end {
        let child = parse_version_node(data, pos)?;
        if child.key == "StringFileInfo" {
            parse_string_file_info(data, &child, &mut info);
        }
        let next = align4(child.end);
        if next <= pos {
            break;
        }
        pos = next;
    }

    if info.populated_fields().is_empty() {
        None
    } else {
        Some(info)
    }
}

fn parse_string_file_info(data: &[u8], sfi: &VersionNode<'_>, info: &mut PeVersionInfo) {
    let mut pos = sfi.children_offset;
    while pos + 6 <= sfi.end {
        let Some(table) = parse_version_node(data, pos) else {
            break;
        };
        let mut entry_pos = table.children_offset;
        while entry_pos + 6 <= table.end {
            let Some(entry) = parse_version_node(data, entry_pos) else {
                break;
            };
            if entry.value_type == 1 && entry.value_len > 0 {
                let (value, _) = read_utf16z(entry.value_bytes, 0, entry.value_bytes.len())
                    .unwrap_or_default();
                info.set_field(&entry.key, value);
            }
            let next_entry = align4(entry.end);
            if next_entry <= entry_pos {
                break;
            }
            entry_pos = next_entry;
        }
        let next = align4(table.end);
        if next <= pos {
            break;
        }
        pos = next;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_file(name: &str) -> std::path::PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("sro_pe_test_{nanos}_{name}"))
    }

    fn push_u16(buf: &mut Vec<u8>, v: u16) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn push_u32(buf: &mut Vec<u8>, v: u32) {
        buf.extend_from_slice(&v.to_le_bytes());
    }

    fn pad4(buf: &mut Vec<u8>) {
        while !buf.len().is_multiple_of(4) {
            buf.push(0);
        }
    }

    fn build_node(key: &str, value_type: u16, value_bytes: &[u8], children: &[u8]) -> Vec<u8> {
        let mut buf = Vec::new();
        push_u16(&mut buf, 0); // wLength placeholder
        let value_len = if value_type == 1 {
            (value_bytes.len() / 2) as u16
        } else {
            value_bytes.len() as u16
        };
        push_u16(&mut buf, value_len);
        push_u16(&mut buf, value_type);
        for unit in key.encode_utf16().chain(std::iter::once(0)) {
            push_u16(&mut buf, unit);
        }
        pad4(&mut buf);
        buf.extend_from_slice(value_bytes);
        if !children.is_empty() {
            pad4(&mut buf);
            buf.extend_from_slice(children);
        }
        let len = buf.len() as u16;
        buf[0..2].copy_from_slice(&len.to_le_bytes());
        buf
    }

    fn utf16z_bytes(s: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in s.encode_utf16().chain(std::iter::once(0)) {
            push_u16(&mut out, unit);
        }
        out
    }

    fn build_version_blob(fields: &[(&str, &str)]) -> Vec<u8> {
        let mut string_entries = Vec::new();
        for (k, v) in fields {
            pad4(&mut string_entries);
            let node = build_node(k, 1, &utf16z_bytes(v), &[]);
            string_entries.extend_from_slice(&node);
        }
        let table = build_node("040904B0", 1, &[], &string_entries);
        let sfi = build_node("StringFileInfo", 1, &[], &table);
        let fixed_info = vec![0u8; 52];
        build_node("VS_VERSION_INFO", 0, &fixed_info, &sfi)
    }

    pub(crate) fn build_minimal_pe_with_version(fields: &[(&str, &str)], pe32_plus: bool) -> Vec<u8> {
        let version_blob = build_version_blob(fields);

        // Resource section layout anchored at RVA 0x2000, file offset 0x200.
        let rsrc_rva: u32 = 0x2000;
        let rsrc_file_off: usize = 0x200;
        let mut rsrc = Vec::new();

        let write_dir_header = |buf: &mut Vec<u8>, id_entries: u16| {
            buf.extend_from_slice(&[0u8; 12]);
            push_u16(buf, 0);
            push_u16(buf, id_entries);
        };

        // Level 0 dir (0x00..0x18)
        write_dir_header(&mut rsrc, 1);
        push_u32(&mut rsrc, RT_VERSION);
        push_u32(&mut rsrc, 0x8000_0000 | 0x18);

        // Level 1 dir (0x18..0x30)
        write_dir_header(&mut rsrc, 1);
        push_u32(&mut rsrc, 1);
        push_u32(&mut rsrc, 0x8000_0000 | 0x30);

        // Level 2 dir (0x30..0x48)
        write_dir_header(&mut rsrc, 1);
        push_u32(&mut rsrc, 0x0409);
        push_u32(&mut rsrc, 0x48);

        // IMAGE_RESOURCE_DATA_ENTRY (0x48..0x58)
        let blob_rel = 0x58u32;
        push_u32(&mut rsrc, rsrc_rva + blob_rel);
        push_u32(&mut rsrc, version_blob.len() as u32);
        push_u32(&mut rsrc, 0);
        push_u32(&mut rsrc, 0);

        rsrc.extend_from_slice(&version_blob);

        let mut pe = vec![0u8; rsrc_file_off + rsrc.len()];
        pe[0..2].copy_from_slice(DOS_MAGIC);
        pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());

        let pe_off = 0x80usize;
        pe[pe_off..pe_off + 4].copy_from_slice(PE_SIGNATURE);

        // COFF header
        let opt_size: u16 = if pe32_plus { 240 } else { 224 };
        pe[pe_off + 6..pe_off + 8].copy_from_slice(&1u16.to_le_bytes()); // NumberOfSections
        pe[pe_off + 20..pe_off + 22].copy_from_slice(&opt_size.to_le_bytes());

        // Optional header
        let opt_off = pe_off + 24;
        if pe32_plus {
            pe[opt_off..opt_off + 2].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
            pe[opt_off + 108..opt_off + 112].copy_from_slice(&16u32.to_le_bytes());
            pe[opt_off + 128..opt_off + 132].copy_from_slice(&rsrc_rva.to_le_bytes());
            pe[opt_off + 132..opt_off + 136].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        } else {
            pe[opt_off..opt_off + 2].copy_from_slice(&PE32_MAGIC.to_le_bytes());
            pe[opt_off + 92..opt_off + 96].copy_from_slice(&16u32.to_le_bytes());
            pe[opt_off + 112..opt_off + 116].copy_from_slice(&rsrc_rva.to_le_bytes());
            pe[opt_off + 116..opt_off + 120].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        }

        // Section header (.rsrc)
        let sec_off = opt_off + usize::from(opt_size);
        pe[sec_off..sec_off + 5].copy_from_slice(b".rsrc");
        pe[sec_off + 8..sec_off + 12].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        pe[sec_off + 12..sec_off + 16].copy_from_slice(&rsrc_rva.to_le_bytes());
        pe[sec_off + 16..sec_off + 20].copy_from_slice(&(rsrc.len() as u32).to_le_bytes());
        pe[sec_off + 20..sec_off + 24].copy_from_slice(&(rsrc_file_off as u32).to_le_bytes());

        pe[rsrc_file_off..rsrc_file_off + rsrc.len()].copy_from_slice(&rsrc);
        pe
    }

    #[test]
    fn parses_pe32_version_info_fields() {
        let pe = build_minimal_pe_with_version(
            &[
                ("ProductName", "phBot"),
                ("OriginalFilename", "phBot.exe"),
                ("CompanyName", "ProjectHax"),
                ("FileDescription", "Silkroad Bot"),
            ],
            false,
        );
        let path = unique_temp_file("pe32.exe");
        fs::write(&path, pe).unwrap();
        let info = read_pe_version_info(&path).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(info.product_name.as_deref(), Some("phBot"));
        assert_eq!(info.original_filename.as_deref(), Some("phBot.exe"));
        assert_eq!(info.company_name.as_deref(), Some("ProjectHax"));
        assert_eq!(info.file_description.as_deref(), Some("Silkroad Bot"));
    }

    #[test]
    fn parses_pe32_plus_version_info_fields() {
        let pe = build_minimal_pe_with_version(&[("InternalName", "mBotLoader")], true);
        let path = unique_temp_file("pe64.exe");
        fs::write(&path, pe).unwrap();
        let info = read_pe_version_info(&path).unwrap();
        let _ = fs::remove_file(&path);

        assert_eq!(info.internal_name.as_deref(), Some("mBotLoader"));
    }

    #[test]
    fn non_pe_and_truncated_files_return_none() {
        let path = unique_temp_file("fake.exe");
        fs::write(&path, b"not a real windows executable").unwrap();
        assert_eq!(read_pe_version_info(&path), None);
        fs::write(&path, b"MZ\x00\x00").unwrap();
        assert_eq!(read_pe_version_info(&path), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn distinguishes_pe32_dll_from_pe64_and_exe() {
        let mut pe32_dll = vec![0u8; 128];
        pe32_dll[0..2].copy_from_slice(b"MZ");
        pe32_dll[0x3C..0x40].copy_from_slice(&64u32.to_le_bytes());
        pe32_dll[64..68].copy_from_slice(b"PE\0\0");
        pe32_dll[68..70].copy_from_slice(&IMAGE_FILE_MACHINE_I386.to_le_bytes());
        pe32_dll[84..86].copy_from_slice(&2u16.to_le_bytes());
        pe32_dll[86..88].copy_from_slice(&IMAGE_FILE_DLL.to_le_bytes());
        pe32_dll[88..90].copy_from_slice(&PE32_MAGIC.to_le_bytes());

        let dll_path = unique_temp_file("valid32.dll");
        fs::write(&dll_path, &pe32_dll).unwrap();
        assert!(is_pe32_dll(&dll_path));

        // Clear IMAGE_FILE_DLL flag -> EXE, not DLL.
        let mut pe32_exe = pe32_dll.clone();
        pe32_exe[86..88].copy_from_slice(&0x0002u16.to_le_bytes());
        fs::write(&dll_path, &pe32_exe).unwrap();
        assert!(!is_pe32_dll(&dll_path));

        // PE32+ (64-bit) DLL must return false.
        let mut pe64_dll = pe32_dll;
        pe64_dll[68..70].copy_from_slice(&0x8664u16.to_le_bytes());
        pe64_dll[88..90].copy_from_slice(&PE32_PLUS_MAGIC.to_le_bytes());
        fs::write(&dll_path, &pe64_dll).unwrap();
        assert!(!is_pe32_dll(&dll_path));

        let _ = fs::remove_file(&dll_path);
    }
}
