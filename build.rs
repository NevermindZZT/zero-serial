use std::env;
use std::fs;
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=assets/zero-serial.ico");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_os != "windows" || target_arch != "x86_64" {
        return;
    }

    let ico_path = PathBuf::from("assets/zero-serial.ico");
    let Ok(ico_bytes) = fs::read(&ico_path) else {
        return;
    };

    if let Some(obj_bytes) = build_ico_coff_rsrc(&ico_bytes) {
        let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
        let obj_path = out_dir.join("zero_serial_icon.o");
        fs::write(&obj_path, obj_bytes).expect("write icon COFF resource");
        println!("cargo:rustc-link-arg-bins={}", obj_path.display());
    }
}

struct IcoEntry<'a> {
    dir_prefix_12: &'a [u8],
    payload: &'a [u8],
}

fn parse_ico(ico: &[u8]) -> Option<Vec<IcoEntry<'_>>> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let kind = u16::from_le_bytes([ico[2], ico[3]]);
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if reserved != 0 || kind != 1 || count == 0 || ico.len() < 6 + count * 16 {
        return None;
    }
    let mut entries = Vec::with_capacity(count);
    for i in 0..count {
        let off = 6 + i * 16;
        let size = u32::from_le_bytes(ico[off + 8..off + 12].try_into().ok()?) as usize;
        let img_off = u32::from_le_bytes(ico[off + 12..off + 16].try_into().ok()?) as usize;
        if img_off.checked_add(size)? > ico.len() {
            return None;
        }
        entries.push(IcoEntry {
            dir_prefix_12: &ico[off..off + 12],
            payload: &ico[img_off..img_off + size],
        });
    }
    Some(entries)
}

fn push_dir_header(buf: &mut Vec<u8>, num_id_entries: u16) {
    buf.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    buf.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    buf.extend_from_slice(&0u16.to_le_bytes()); // MajorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // MinorVersion
    buf.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
    buf.extend_from_slice(&num_id_entries.to_le_bytes()); // NumberOfIdEntries
}

fn push_dir_entry(buf: &mut Vec<u8>, id: u32, offset_to_data: u32) {
    buf.extend_from_slice(&id.to_le_bytes());
    buf.extend_from_slice(&offset_to_data.to_le_bytes());
}

fn align4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

/// Builds a minimal x86_64 COFF `.o` containing a `.rsrc` section with `RT_ICON` (3)
/// and `RT_GROUP_ICON` (14), using `IMAGE_REL_AMD64_ADDR32NB` (type 3) relocations.
fn build_ico_coff_rsrc(ico: &[u8]) -> Option<Vec<u8>> {
    let entries = parse_ico(ico)?;
    let n = entries.len();

    let mut group_blob = Vec::with_capacity(6 + n * 14);
    group_blob.extend_from_slice(&0u16.to_le_bytes()); // Reserved
    group_blob.extend_from_slice(&1u16.to_le_bytes()); // Type = ICON
    group_blob.extend_from_slice(&(n as u16).to_le_bytes());
    for (idx, e) in entries.iter().enumerate() {
        group_blob.extend_from_slice(e.dir_prefix_12);
        group_blob.extend_from_slice(&((idx + 1) as u16).to_le_bytes());
    }

    // Build `.rsrc` section bytes
    let mut rsrc = Vec::new();

    // Level 1: Root (2 entries: RT_ICON=3, RT_GROUP_ICON=14)
    let lvl2_icon_off = 16 + 2 * 8;
    let lvl2_group_off = lvl2_icon_off + 16 + n * 8;
    let lvl3_start = lvl2_group_off + 16 + 8;
    let lvl3_size = 16 + 8; // 1 lang entry each
    let data_entries_start = lvl3_start + (n + 1) * lvl3_size;
    let total_data_entries = n + 1;
    let blobs_start = data_entries_start + total_data_entries * 16;

    // Root dir
    push_dir_header(&mut rsrc, 2);
    push_dir_entry(&mut rsrc, 3, 0x8000_0000 | (lvl2_icon_off as u32));
    push_dir_entry(&mut rsrc, 14, 0x8000_0000 | (lvl2_group_off as u32));

    // Level 2: RT_ICON (IDs 1..=n)
    debug_assert_eq!(rsrc.len(), lvl2_icon_off);
    push_dir_header(&mut rsrc, n as u16);
    for i in 0..n {
        let lvl3_off = lvl3_start + i * lvl3_size;
        push_dir_entry(&mut rsrc, (i + 1) as u32, 0x8000_0000 | (lvl3_off as u32));
    }

    // Level 2: RT_GROUP_ICON (ID 1)
    debug_assert_eq!(rsrc.len(), lvl2_group_off);
    push_dir_header(&mut rsrc, 1);
    let grp_lvl3_off = lvl3_start + n * lvl3_size;
    push_dir_entry(&mut rsrc, 1, 0x8000_0000 | (grp_lvl3_off as u32));

    // Level 3: Language entries (0x0409) pointing to IMAGE_RESOURCE_DATA_ENTRY
    debug_assert_eq!(rsrc.len(), lvl3_start);
    for i in 0..total_data_entries {
        push_dir_header(&mut rsrc, 1);
        let de_off = data_entries_start + i * 16;
        push_dir_entry(&mut rsrc, 0x0409, de_off as u32);
    }

    // Reserve space for IMAGE_RESOURCE_DATA_ENTRY table + write blobs
    debug_assert_eq!(rsrc.len(), data_entries_start);
    rsrc.resize(blobs_start, 0);

    let mut reloc_offsets = Vec::with_capacity(total_data_entries);

    for (i, e) in entries.iter().enumerate() {
        align4(&mut rsrc);
        let blob_off = rsrc.len() as u32;
        rsrc.extend_from_slice(e.payload);
        let de_off = data_entries_start + i * 16;
        rsrc[de_off..de_off + 4].copy_from_slice(&blob_off.to_le_bytes());
        rsrc[de_off + 4..de_off + 8].copy_from_slice(&(e.payload.len() as u32).to_le_bytes());
        reloc_offsets.push(de_off as u32);
    }

    align4(&mut rsrc);
    let grp_blob_off = rsrc.len() as u32;
    rsrc.extend_from_slice(&group_blob);
    let grp_de_off = data_entries_start + n * 16;
    rsrc[grp_de_off..grp_de_off + 4].copy_from_slice(&grp_blob_off.to_le_bytes());
    rsrc[grp_de_off + 4..grp_de_off + 8].copy_from_slice(&(group_blob.len() as u32).to_le_bytes());
    reloc_offsets.push(grp_de_off as u32);

    align4(&mut rsrc);

    // Assemble COFF object: 20B file header + 40B section header + rsrc + relocs + symbol table
    let ptr_raw_data: u32 = 20 + 40;
    let size_raw_data = rsrc.len() as u32;
    let ptr_relocs = ptr_raw_data + size_raw_data;
    let num_relocs = reloc_offsets.len() as u16;
    let ptr_symtab = ptr_relocs + (reloc_offsets.len() as u32) * 10;

    let mut obj = Vec::new();
    // COFF File Header (20 bytes)
    obj.extend_from_slice(&0x8664u16.to_le_bytes()); // Machine: AMD64
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    obj.extend_from_slice(&ptr_symtab.to_le_bytes()); // PointerToSymbolTable
    obj.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // Section Header ".rsrc" (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&size_raw_data.to_le_bytes());
    obj.extend_from_slice(&ptr_raw_data.to_le_bytes());
    obj.extend_from_slice(&ptr_relocs.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&num_relocs.to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&0x4000_0040u32.to_le_bytes()); // INITIALIZED_DATA | MEM_READ

    // Section raw bytes
    obj.extend_from_slice(&rsrc);

    // Relocations (10 bytes each: VirtualAddress u32, SymbolTableIndex u32, Type u16 = 3 ADDR32NB)
    for va in reloc_offsets {
        obj.extend_from_slice(&va.to_le_bytes());
        obj.extend_from_slice(&0u32.to_le_bytes()); // Symbol 0 = ".rsrc"
        obj.extend_from_slice(&3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }

    // Symbol Table (1 symbol, 18 bytes) + empty String Table (4 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber (1-based)
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.push(3); // StorageClass: IMAGE_SYM_CLASS_STATIC
    obj.push(0); // NumberOfAuxSymbols
    obj.extend_from_slice(&4u32.to_le_bytes()); // String table size = 4

    Some(obj)
}
