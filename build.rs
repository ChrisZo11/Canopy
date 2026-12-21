use std::env;
use std::fs;
use std::path::PathBuf;

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;

const COMCTL6_MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
</assembly>"#;

fn main() {
    println!("cargo:rerun-if-changed=assets/canopy.ico");
    println!("cargo:rerun-if-changed=build.rs");

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    let target_env = env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();
    let target_arch = env::var("CARGO_CFG_TARGET_ARCH").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir.join("assets").join("canopy.ico");
    let ico_bytes = fs::read(&ico_path)
        .unwrap_or_else(|e| panic!("Failed to read {}: {e}", ico_path.display()));

    let frames = parse_ico(&ico_bytes);
    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());

    let mut grp = Vec::with_capacity(6 + frames.len() * 14);
    grp.extend_from_slice(&0u16.to_le_bytes()); // idReserved
    grp.extend_from_slice(&1u16.to_le_bytes()); // idType = 1 (icon)
    grp.extend_from_slice(&(frames.len() as u16).to_le_bytes()); // idCount
    for (idx, frame) in frames.iter().enumerate() {
        grp.push(frame.width);
        grp.push(frame.height);
        grp.push(frame.color_count);
        grp.push(frame.reserved);
        grp.extend_from_slice(&(if frame.planes == 0 { 1 } else { frame.planes }).to_le_bytes());
        grp.extend_from_slice(
            &(if frame.bit_count == 0 { 32 } else { frame.bit_count }).to_le_bytes(),
        );
        grp.extend_from_slice(&(frame.size as u32).to_le_bytes());
        grp.extend_from_slice(&((idx + 1) as u16).to_le_bytes());
    }

    let ver_res = build_version_info(&pkg_version);
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));

    if target_env == "msvc" {
        let mut res = Vec::new();
        // Standard 32-byte empty resource header required at the start of a .res file.
        res.extend_from_slice(&[
            0x00, 0x00, 0x00, 0x00, // DataSize = 0
            0x20, 0x00, 0x00, 0x00, // HeaderSize = 32
            0xFF, 0xFF, 0x00, 0x00, // TYPE = 0
            0xFF, 0xFF, 0x00, 0x00, // NAME = 0
            0x00, 0x00, 0x00, 0x00, // DataVersion
            0x00, 0x00,             // MemoryFlags
            0x00, 0x00,             // LanguageId
            0x00, 0x00, 0x00, 0x00, // Version
            0x00, 0x00, 0x00, 0x00, // Characteristics
        ]);

        for (idx, frame) in frames.iter().enumerate() {
            let icon_id = (idx + 1) as u16;
            let slice = &ico_bytes[frame.offset..frame.offset + frame.size];
            write_res_entry(&mut res, RT_ICON, icon_id, slice);
        }
        write_res_entry(&mut res, RT_GROUP_ICON, 1, &grp);
        write_res_entry(&mut res, RT_VERSION, 1, &ver_res);
        write_res_entry(&mut res, RT_MANIFEST, 1, COMCTL6_MANIFEST.as_bytes());

        let res_path = out_dir.join("canopy.res");
        fs::write(&res_path, &res)
            .unwrap_or_else(|e| panic!("Failed to write {}: {e}", res_path.display()));
        println!("cargo:rustc-link-arg-bins={}", res_path.display());
    } else {
        let Some((machine, reloc_type)) = coff_arch_params(&target_arch) else {
            return;
        };
        let icon_leaves: Vec<(u16, &[u8])> = frames
            .iter()
            .enumerate()
            .map(|(idx, frame)| {
                (
                    (idx + 1) as u16,
                    &ico_bytes[frame.offset..frame.offset + frame.size],
                )
            })
            .collect();
        let groups: Vec<(u16, Vec<(u16, &[u8])>)> = vec![
            (RT_ICON, icon_leaves),
            (RT_GROUP_ICON, vec![(1, grp.as_slice())]),
            (RT_VERSION, vec![(1, ver_res.as_slice())]),
            (RT_MANIFEST, vec![(1, COMCTL6_MANIFEST.as_bytes())]),
        ];
        let obj = build_coff_rsrc_object(machine, reloc_type, &groups);
        let obj_path = out_dir.join("canopy_rsrc.o");
        fs::write(&obj_path, &obj)
            .unwrap_or_else(|e| panic!("Failed to write {}: {e}", obj_path.display()));
        println!("cargo:rustc-link-arg-bins={}", obj_path.display());
    }
}

fn coff_arch_params(arch: &str) -> Option<(u16, u16)> {
    match arch {
        "x86_64" => Some((0x8664, 3)),  // IMAGE_FILE_MACHINE_AMD64, IMAGE_REL_AMD64_ADDR32NB
        "x86" => Some((0x014C, 7)),     // IMAGE_FILE_MACHINE_I386, IMAGE_REL_I386_DIR32NB
        "aarch64" => Some((0xAA64, 2)), // IMAGE_FILE_MACHINE_ARM64, IMAGE_REL_ARM64_ADDR32NB
        _ => None,
    }
}

fn push_dir_header(out: &mut Vec<u8>, id_entries: u16) {
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    out.extend_from_slice(&0u16.to_le_bytes()); // MajorVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // MinorVersion
    out.extend_from_slice(&0u16.to_le_bytes()); // NumberOfNamedEntries
    out.extend_from_slice(&id_entries.to_le_bytes()); // NumberOfIdEntries
}

fn push_dir_entry(out: &mut Vec<u8>, id: u32, offset: u32) {
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes());
}

fn build_coff_rsrc_object(
    machine: u16,
    reloc_type: u16,
    groups: &[(u16, Vec<(u16, &[u8])>)],
) -> Vec<u8> {
    const LANG_EN_US: u32 = 0x0409;
    const DIR_HDR_SIZE: usize = 16;
    const DIR_ENTRY_SIZE: usize = 8;
    const DATA_ENTRY_SIZE: usize = 16;

    let total_leaves: usize = groups.iter().map(|(_, items)| items.len()).sum();

    // Layout pass: compute section-relative offsets for every directory and leaf.
    let level1_size = DIR_HDR_SIZE + groups.len() * DIR_ENTRY_SIZE;
    let mut level2_offsets = Vec::with_capacity(groups.len());
    let mut cursor = level1_size;
    for (_, items) in groups {
        level2_offsets.push(cursor);
        cursor += DIR_HDR_SIZE + items.len() * DIR_ENTRY_SIZE;
    }

    let mut level3_offsets = Vec::with_capacity(total_leaves);
    for (_, items) in groups {
        for _ in items {
            level3_offsets.push(cursor);
            cursor += DIR_HDR_SIZE + DIR_ENTRY_SIZE;
        }
    }

    let data_entries_start = cursor;
    cursor += total_leaves * DATA_ENTRY_SIZE;
    while cursor % 4 != 0 {
        cursor += 1;
    }

    let mut payload_offsets = Vec::with_capacity(total_leaves);
    for (_, items) in groups {
        for (_, payload) in items {
            while cursor % 4 != 0 {
                cursor += 1;
            }
            payload_offsets.push(cursor);
            cursor += payload.len();
        }
    }
    while cursor % 4 != 0 {
        cursor += 1;
    }

    // Serialization pass: emit .rsrc section bytes and collect COFF relocations.
    let mut rsrc = Vec::with_capacity(cursor);
    let mut relocs: Vec<u32> = Vec::with_capacity(total_leaves);

    // Level 1 (Type directory)
    push_dir_header(&mut rsrc, groups.len() as u16);
    for (idx, (type_id, _)) in groups.iter().enumerate() {
        push_dir_entry(
            &mut rsrc,
            *type_id as u32,
            0x8000_0000 | (level2_offsets[idx] as u32),
        );
    }

    // Level 2 (ID directories)
    let mut leaf_idx = 0usize;
    for (_, items) in groups {
        push_dir_header(&mut rsrc, items.len() as u16);
        for (res_id, _) in items {
            push_dir_entry(
                &mut rsrc,
                *res_id as u32,
                0x8000_0000 | (level3_offsets[leaf_idx] as u32),
            );
            leaf_idx += 1;
        }
    }

    // Level 3 (Language directories)
    for i in 0..total_leaves {
        push_dir_header(&mut rsrc, 1);
        let data_entry_off = (data_entries_start + i * DATA_ENTRY_SIZE) as u32;
        push_dir_entry(&mut rsrc, LANG_EN_US, data_entry_off);
    }

    // IMAGE_RESOURCE_DATA_ENTRY table
    leaf_idx = 0;
    for (_, items) in groups {
        for (_, payload) in items {
            let entry_off = rsrc.len() as u32;
            relocs.push(entry_off);
            rsrc.extend_from_slice(&(payload_offsets[leaf_idx] as u32).to_le_bytes()); // OffsetToData (relocated)
            rsrc.extend_from_slice(&(payload.len() as u32).to_le_bytes()); // Size
            rsrc.extend_from_slice(&0u32.to_le_bytes()); // CodePage
            rsrc.extend_from_slice(&0u32.to_le_bytes()); // Reserved
            leaf_idx += 1;
        }
    }

    // Payloads
    for (_, items) in groups {
        for (_, payload) in items {
            pad4(&mut rsrc);
            rsrc.extend_from_slice(payload);
        }
    }
    pad4(&mut rsrc);

    // Wrap .rsrc section inside a standard Windows COFF object file.
    let ptr_to_raw_data: u32 = 20 + 40;
    let ptr_to_relocs: u32 = ptr_to_raw_data + rsrc.len() as u32;
    let ptr_to_symtab: u32 = ptr_to_relocs + (relocs.len() * 10) as u32;

    let mut obj = Vec::with_capacity(ptr_to_symtab as usize + 18 + 4);

    // COFF File Header (20 bytes)
    obj.extend_from_slice(&machine.to_le_bytes());
    obj.extend_from_slice(&1u16.to_le_bytes()); // NumberOfSections
    obj.extend_from_slice(&0u32.to_le_bytes()); // TimeDateStamp
    obj.extend_from_slice(&ptr_to_symtab.to_le_bytes());
    obj.extend_from_slice(&1u32.to_le_bytes()); // NumberOfSymbols
    obj.extend_from_slice(&0u16.to_le_bytes()); // SizeOfOptionalHeader
    obj.extend_from_slice(&0u16.to_le_bytes()); // Characteristics

    // Section Header ".rsrc" (40 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualSize
    obj.extend_from_slice(&0u32.to_le_bytes()); // VirtualAddress
    obj.extend_from_slice(&(rsrc.len() as u32).to_le_bytes()); // SizeOfRawData
    obj.extend_from_slice(&ptr_to_raw_data.to_le_bytes());
    obj.extend_from_slice(&ptr_to_relocs.to_le_bytes());
    obj.extend_from_slice(&0u32.to_le_bytes()); // PointerToLinenumbers
    obj.extend_from_slice(&(relocs.len() as u16).to_le_bytes());
    obj.extend_from_slice(&0u16.to_le_bytes()); // NumberOfLinenumbers
    obj.extend_from_slice(&0x4030_0040u32.to_le_bytes()); // IMAGE_SCN_CNT_INITIALIZED_DATA | MEM_READ | ALIGN_4BYTES

    // Section Raw Data
    obj.extend_from_slice(&rsrc);

    // Relocations (10 bytes each)
    for va in relocs {
        obj.extend_from_slice(&va.to_le_bytes()); // VirtualAddress
        obj.extend_from_slice(&0u32.to_le_bytes()); // SymbolTableIndex = 0 (.rsrc section symbol)
        obj.extend_from_slice(&reloc_type.to_le_bytes());
    }

    // Symbol Table: 1 section symbol for ".rsrc" (18 bytes)
    obj.extend_from_slice(b".rsrc\0\0\0");
    obj.extend_from_slice(&0u32.to_le_bytes()); // Value
    obj.extend_from_slice(&1i16.to_le_bytes()); // SectionNumber (1-based)
    obj.extend_from_slice(&0u16.to_le_bytes()); // Type
    obj.push(3u8); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(0u8); // NumberOfAuxSymbols

    // String Table (4 bytes, empty)
    obj.extend_from_slice(&4u32.to_le_bytes());

    obj
}

struct IcoFrame {
    width: u8,
    height: u8,
    color_count: u8,
    reserved: u8,
    planes: u16,
    bit_count: u16,
    size: usize,
    offset: usize,
}

fn read_u16_le(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32_le(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn parse_ico(data: &[u8]) -> Vec<IcoFrame> {
    assert!(data.len() >= 6, "canopy.ico is truncated");
    let reserved = read_u16_le(data, 0);
    let kind = read_u16_le(data, 2);
    let count = read_u16_le(data, 4) as usize;
    assert_eq!(reserved, 0, "Invalid ICO header reserved field");
    assert_eq!(kind, 1, "Invalid ICO header type field");
    assert!(count > 0, "ICO file has zero frames");

    let dir_end = 6 + count * 16;
    assert!(data.len() >= dir_end, "ICO directory is truncated");

    let mut frames = Vec::with_capacity(count);
    for i in 0..count {
        let base = 6 + i * 16;
        let width = data[base];
        let height = data[base + 1];
        let color_count = data[base + 2];
        let entry_reserved = data[base + 3];
        let planes = read_u16_le(data, base + 4);
        let bit_count = read_u16_le(data, base + 6);
        let size = read_u32_le(data, base + 8) as usize;
        let offset = read_u32_le(data, base + 12) as usize;
        assert!(
            offset.checked_add(size).is_some_and(|end| end <= data.len()),
            "ICO frame {i} out of bounds"
        );
        frames.push(IcoFrame {
            width,
            height,
            color_count,
            reserved: entry_reserved,
            planes,
            bit_count,
            size,
            offset,
        });
    }
    frames
}

fn write_res_entry(out: &mut Vec<u8>, res_type: u16, res_id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_type.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&res_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x1030u16.to_le_bytes()); // MemoryFlags: MOVEABLE | PURE | DISCARDABLE
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // LanguageId: en-US
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    while out.len() % 4 != 0 {
        out.push(0);
    }
}

fn pad4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn push_utf16z(buf: &mut Vec<u8>, s: &str) {
    for unit in s.encode_utf16() {
        buf.extend_from_slice(&unit.to_le_bytes());
    }
    buf.extend_from_slice(&0u16.to_le_bytes());
}

fn build_version_node(
    key: &str,
    w_type: u16,
    w_value_len: u16,
    value: &[u8],
    children: &[Vec<u8>],
) -> Vec<u8> {
    let mut node = Vec::new();
    node.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    node.extend_from_slice(&w_value_len.to_le_bytes());
    node.extend_from_slice(&w_type.to_le_bytes());
    push_utf16z(&mut node, key);
    pad4(&mut node);
    if !value.is_empty() {
        node.extend_from_slice(value);
        if !children.is_empty() {
            pad4(&mut node);
        }
    }
    for (i, child) in children.iter().enumerate() {
        if i > 0 {
            pad4(&mut node);
        }
        node.extend_from_slice(child);
    }
    let total_len = node.len() as u16;
    node[0..2].copy_from_slice(&total_len.to_le_bytes());
    node
}

fn build_string_entry(key: &str, val: &str) -> Vec<u8> {
    let mut val_bytes = Vec::new();
    push_utf16z(&mut val_bytes, val);
    let val_units = (val_bytes.len() / 2) as u16;
    build_version_node(key, 1, val_units, &val_bytes, &[])
}

fn parse_version_quad(ver: &str) -> (u16, u16, u16, u16) {
    let core = ver.split(['-', '+']).next().unwrap_or(ver);
    let mut parts = core.split('.');
    let maj = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let min = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let pat = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let bld = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (maj, min, pat, bld)
}

fn build_version_info(pkg_version: &str) -> Vec<u8> {
    let (maj, min, pat, bld) = parse_version_quad(pkg_version);
    let file_ver_str = format!("{maj}.{min}.{pat}.{bld}");

    let ms = ((maj as u32) << 16) | (min as u32);
    let ls = ((pat as u32) << 16) | (bld as u32);

    let mut fixed = Vec::with_capacity(52);
    for word in [
        0xFEEF_04BDu32, // dwSignature
        0x0001_0000u32, // dwStrucVersion
        ms,             // dwFileVersionMS
        ls,             // dwFileVersionLS
        ms,             // dwProductVersionMS
        ls,             // dwProductVersionLS
        0x0000_003Fu32, // dwFileFlagsMask
        0x0000_0000u32, // dwFileFlags
        0x0004_0004u32, // dwFileOS (VOS_NT_WINDOWS32)
        0x0000_0001u32, // dwFileType (VFT_APP)
        0x0000_0000u32, // dwFileSubtype
        0x0000_0000u32, // dwFileDateMS
        0x0000_0000u32, // dwFileDateLS
    ] {
        fixed.extend_from_slice(&word.to_le_bytes());
    }

    let string_entries = [
        build_string_entry("CompanyName", "ChrisZo11"),
        build_string_entry("FileDescription", "Canopy"),
        build_string_entry("FileVersion", &file_ver_str),
        build_string_entry("InternalName", "canopy.exe"),
        build_string_entry("LegalCopyright", "Copyright (c) ChrisZo11"),
        build_string_entry("OriginalFilename", "canopy.exe"),
        build_string_entry("ProductName", "Canopy"),
        build_string_entry("ProductVersion", pkg_version),
    ];
    let string_table = build_version_node("040904B0", 1, 0, &[], &string_entries);
    let string_file_info = build_version_node("StringFileInfo", 1, 0, &[], &[string_table]);

    let mut trans_val = Vec::with_capacity(4);
    trans_val.extend_from_slice(&0x0409u16.to_le_bytes()); // en-US
    trans_val.extend_from_slice(&0x04B0u16.to_le_bytes()); // Unicode (1200)
    let translation = build_version_node("Translation", 0, 4, &trans_val, &[]);
    let var_file_info = build_version_node("VarFileInfo", 1, 0, &[], &[translation]);

    build_version_node(
        "VS_VERSION_INFO",
        0,
        fixed.len() as u16,
        &fixed,
        &[string_file_info, var_file_info],
    )
}
