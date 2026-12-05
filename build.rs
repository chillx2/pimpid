use std::env;
use std::fs;
use std::path::PathBuf;

fn align4(buf: &mut Vec<u8>) {
    while buf.len() % 4 != 0 {
        buf.push(0);
    }
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_utf16z(buf: &mut Vec<u8>, s: &str) {
    for u in s.encode_utf16() {
        push_u16(buf, u);
    }
    push_u16(buf, 0);
}

/// Builds a standard Win32 binary `VS_VERSIONINFO` structure (`RT_VERSION`).
fn build_version_info(version_str: &str) -> Vec<u8> {
    let parts: Vec<u16> = version_str
        .split('.')
        .map(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>())
        .map(|s| s.parse::<u16>().unwrap_or(0))
        .collect();
    let v_maj = *parts.first().unwrap_or(&0);
    let v_min = *parts.get(1).unwrap_or(&1);
    let v_pat = *parts.get(2).unwrap_or(&0);
    let v_bld = *parts.get(3).unwrap_or(&0);

    fn write_version_node(
        key: &str,
        value_bytes: &[u8],
        is_text_value: bool,
        children: &[Vec<u8>],
    ) -> Vec<u8> {
        let mut node = Vec::new();
        push_u16(&mut node, 0); // placeholder wLength
        if is_text_value {
            // wValueLength is in WCHARs (u16 units) for text nodes
            push_u16(&mut node, (value_bytes.len() / 2) as u16);
            push_u16(&mut node, 1); // wType = 1 (text)
        } else {
            push_u16(&mut node, value_bytes.len() as u16);
            push_u16(&mut node, 0); // wType = 0 (binary)
        }
        push_utf16z(&mut node, key);
        align4(&mut node);
        if !value_bytes.is_empty() {
            node.extend_from_slice(value_bytes);
            align4(&mut node);
        }
        for ch in children {
            align4(&mut node);
            node.extend_from_slice(ch);
        }
        let len = node.len() as u16;
        node[0..2].copy_from_slice(&len.to_le_bytes());
        node
    }

    fn string_pair(k: &str, v: &str) -> Vec<u8> {
        let mut val = Vec::new();
        push_utf16z(&mut val, v);
        write_version_node(k, &val, true, &[])
    }

    let full_ver = format!("{v_maj}.{v_min}.{v_pat}.{v_bld}");
    let strings = vec![
        string_pair("CompanyName", "Pimpid Contributors"),
        string_pair(
            "FileDescription",
            "Pimpid (พิมพ์ผิด) — Automatic Thai/English Keyboard Switcher",
        ),
        string_pair("FileVersion", &full_ver),
        string_pair("InternalName", "pimpid"),
        string_pair("LegalCopyright", "Copyright (c) 2026 Pimpid Contributors"),
        string_pair("OriginalFilename", "pimpid.exe"),
        string_pair("ProductName", "Pimpid (พิมพ์ผิด)"),
        string_pair("ProductVersion", version_str),
    ];

    // Lang 0409 (US English) + CodePage 04B0 (1200 UTF-16LE)
    let string_table = write_version_node("040904B0", &[], true, &strings);
    let string_file_info = write_version_node("StringFileInfo", &[], true, &[string_table]);

    let mut trans_val = Vec::new();
    push_u16(&mut trans_val, 0x0409);
    push_u16(&mut trans_val, 0x04B0);
    let var_translation = write_version_node("Translation", &trans_val, false, &[]);
    let var_file_info = write_version_node("VarFileInfo", &[], true, &[var_translation]);

    // VS_FIXEDFILEINFO (52 bytes)
    let mut fixed = Vec::with_capacity(52);
    push_u32(&mut fixed, 0xFEEF_04BD); // dwSignature
    push_u32(&mut fixed, 0x0001_0000); // dwStrucVersion
    push_u32(&mut fixed, ((v_maj as u32) << 16) | (v_min as u32)); // dwFileVersionMS
    push_u32(&mut fixed, ((v_pat as u32) << 16) | (v_bld as u32)); // dwFileVersionLS
    push_u32(&mut fixed, ((v_maj as u32) << 16) | (v_min as u32)); // dwProductVersionMS
    push_u32(&mut fixed, ((v_pat as u32) << 16) | (v_bld as u32)); // dwProductVersionLS
    push_u32(&mut fixed, 0x3F); // dwFileFlagsMask
    push_u32(&mut fixed, 0x00); // dwFileFlags
    push_u32(&mut fixed, 0x0004_0004); // dwFileOS = VOS_NT_WINDOWS32
    push_u32(&mut fixed, 0x01); // dwFileType = VFT_APP
    push_u32(&mut fixed, 0x00); // dwFileSubtype
    push_u32(&mut fixed, 0x00); // dwFileDateMS
    push_u32(&mut fixed, 0x00); // dwFileDateLS

    write_version_node(
        "VS_VERSION_INFO",
        &fixed,
        false,
        &[string_file_info, var_file_info],
    )
}

/// Parses `.ico` file into individual `RT_ICON` frames + a single `RT_GROUP_ICON` directory.
fn parse_ico(ico_bytes: &[u8]) -> (Vec<Vec<u8>>, Vec<u8>) {
    assert!(ico_bytes.len() >= 6, "Invalid .ico header");
    let count = u16::from_le_bytes([ico_bytes[4], ico_bytes[5]]) as usize;
    let mut icons = Vec::with_capacity(count);
    let mut grp = Vec::with_capacity(6 + count * 14);
    grp.extend_from_slice(&ico_bytes[0..6]);

    for i in 0..count {
        let base = 6 + i * 16;
        let entry = &ico_bytes[base..base + 16];
        let bytes_in_res =
            u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let img_offset =
            u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        icons.push(ico_bytes[img_offset..img_offset + bytes_in_res].to_vec());

        // GRPICONDIRENTRY: first 12 bytes identical to ICONDIRENTRY + u16 resource ID (1-based)
        grp.extend_from_slice(&entry[0..12]);
        push_u16(&mut grp, (i + 1) as u16);
    }
    (icons, grp)
}

/// Emits a valid x86_64 COFF object (`.o` / `.obj`) containing `.rsrc` for both GNU `ld` and MSVC `link`.
fn build_coff_rsrc_object(
    ico_bytes: &[u8],
    version_bytes: &[u8],
    manifest_bytes: &[u8],
) -> Vec<u8> {
    let (icon_frames, grp_icon) = parse_ico(ico_bytes);

    // Collect `(type_id, res_id, payload)` sorted ascending by `(type_id, res_id)`
    // RT_ICON = 3, RT_GROUP_ICON = 14, RT_VERSION = 16, RT_MANIFEST = 24
    let mut items: Vec<(u16, u16, Vec<u8>)> = Vec::new();
    for (idx, frame) in icon_frames.into_iter().enumerate() {
        items.push((3, (idx + 1) as u16, frame));
    }
    items.push((14, 1, grp_icon));
    items.push((16, 1, version_bytes.to_vec()));
    items.push((24, 1, manifest_bytes.to_vec()));

    // Group by type_id preserving sorted order
    let mut type_groups: Vec<(u16, Vec<(u16, Vec<u8>)>)> = Vec::new();
    for (t, id, data) in items {
        if let Some(last) = type_groups.last_mut() {
            if last.0 == t {
                last.1.push((id, data));
                continue;
            }
        }
        type_groups.push((t, vec![(id, data)]));
    }

    let num_types = type_groups.len();
    let total_items: usize = type_groups.iter().map(|(_, v)| v.len()).sum();

    // Calculate deterministic layout inside `.rsrc`:
    // 1. Level 1 (Root directory): 16 + num_types * 8
    // 2. Level 2 (Type directories): for each type group, 16 + group.len() * 8
    // 3. Level 3 (Lang directories): for each item, 16 + 1 * 8 = 24
    // 4. Data entries (`IMAGE_RESOURCE_DATA_ENTRY`): total_items * 16
    // 5. Raw payloads (8-byte aligned)
    let lvl1_offset = 0usize;
    let lvl1_size = 16 + num_types * 8;

    let mut lvl2_offsets = Vec::with_capacity(num_types);
    let mut cursor = lvl1_offset + lvl1_size;
    for (_, grp) in &type_groups {
        lvl2_offsets.push(cursor);
        cursor += 16 + grp.len() * 8;
    }

    let lvl3_start = cursor;
    cursor += total_items * 24;

    let data_entries_start = cursor;
    cursor += total_items * 16;

    while cursor % 8 != 0 {
        cursor += 1;
    }
    let payloads_start = cursor;

    let mut rsrc = Vec::new();

    // Helper for IMAGE_RESOURCE_DIRECTORY header (16 bytes)
    let write_dir_header = |buf: &mut Vec<u8>, id_count: u16| {
        push_u32(buf, 0); // Characteristics
        push_u32(buf, 0); // TimeDateStamp
        push_u16(buf, 0); // MajorVersion
        push_u16(buf, 0); // MinorVersion
        push_u16(buf, 0); // NumberOfNamedEntries
        push_u16(buf, id_count); // NumberOfIdEntries
    };

    // 1. Write Root Directory
    write_dir_header(&mut rsrc, num_types as u16);
    for (t_idx, (type_id, _)) in type_groups.iter().enumerate() {
        push_u32(&mut rsrc, *type_id as u32);
        push_u32(&mut rsrc, 0x8000_0000 | (lvl2_offsets[t_idx] as u32));
    }

    // 2. Write Type Directories
    let mut item_flat_idx = 0usize;
    for (_, grp) in &type_groups {
        write_dir_header(&mut rsrc, grp.len() as u16);
        for (res_id, _) in grp {
            let lvl3_off = lvl3_start + item_flat_idx * 24;
            push_u32(&mut rsrc, *res_id as u32);
            push_u32(&mut rsrc, 0x8000_0000 | (lvl3_off as u32));
            item_flat_idx += 1;
        }
    }

    // 3. Write Language Directories (Language = 0x0409 US English)
    for idx in 0..total_items {
        write_dir_header(&mut rsrc, 1);
        let data_entry_off = data_entries_start + idx * 16;
        push_u32(&mut rsrc, 0x0409);
        push_u32(&mut rsrc, data_entry_off as u32);
    }

    // Prepare payloads & relocations
    let mut payload_blob = Vec::new();
    let mut relocations: Vec<u32> = Vec::with_capacity(total_items);

    // 4. Write IMAGE_RESOURCE_DATA_ENTRY records
    let mut flat_idx = 0usize;
    for (_, grp) in &type_groups {
        for (_, bytes) in grp {
            while payload_blob.len() % 8 != 0 {
                payload_blob.push(0);
            }
            let data_off_in_rsrc = (payloads_start + payload_blob.len()) as u32;
            let entry_rva_field_off = (data_entries_start + flat_idx * 16) as u32;
            relocations.push(entry_rva_field_off);

            push_u32(&mut rsrc, data_off_in_rsrc); // OffsetToData (relocated by IMAGE_REL_AMD64_ADDR32NB)
            push_u32(&mut rsrc, bytes.len() as u32); // Size
            push_u32(&mut rsrc, 0); // CodePage
            push_u32(&mut rsrc, 0); // Reserved

            payload_blob.extend_from_slice(bytes);
            flat_idx += 1;
        }
    }

    while rsrc.len() < payloads_start {
        rsrc.push(0);
    }
    rsrc.extend_from_slice(&payload_blob);
    align4(&mut rsrc);

    // Assemble x86_64 COFF Object File
    let raw_data_ptr = 20 + 40; // FileHeader (20) + 1 SectionHeader (40)
    let reloc_ptr = raw_data_ptr + rsrc.len();
    let symtab_ptr = reloc_ptr + relocations.len() * 10;

    let mut coff = Vec::with_capacity(symtab_ptr + 18 + 4);

    // IMAGE_FILE_HEADER (20 bytes)
    push_u16(&mut coff, 0x8664); // IMAGE_FILE_MACHINE_AMD64
    push_u16(&mut coff, 1); // NumberOfSections = 1
    push_u32(&mut coff, 0); // TimeDateStamp
    push_u32(&mut coff, symtab_ptr as u32); // PointerToSymbolTable
    push_u32(&mut coff, 1); // NumberOfSymbols = 1
    push_u16(&mut coff, 0); // SizeOfOptionalHeader = 0
    push_u16(&mut coff, 0); // Characteristics

    // IMAGE_SECTION_HEADER (40 bytes)
    coff.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut coff, 0); // VirtualSize
    push_u32(&mut coff, 0); // VirtualAddress
    push_u32(&mut coff, rsrc.len() as u32); // SizeOfRawData
    push_u32(&mut coff, raw_data_ptr as u32); // PointerToRawData
    push_u32(&mut coff, reloc_ptr as u32); // PointerToRelocations
    push_u32(&mut coff, 0); // PointerToLinenumbers
    push_u16(&mut coff, relocations.len() as u16); // NumberOfRelocations
    push_u16(&mut coff, 0); // NumberOfLinenumbers
    // IMAGE_SCN_CNT_INITIALIZED_DATA (0x40) | IMAGE_SCN_ALIGN_4BYTES (0x00300000) | IMAGE_SCN_MEM_READ (0x40000000)
    push_u32(&mut coff, 0x4030_0040);

    // Raw `.rsrc` section bytes
    coff.extend_from_slice(&rsrc);

    // COFF Relocations (10 bytes each)
    for rva_off in relocations {
        push_u32(&mut coff, rva_off); // VirtualAddress
        push_u32(&mut coff, 0); // SymbolTableIndex = 0 (.rsrc section symbol)
        push_u16(&mut coff, 0x0003); // IMAGE_REL_AMD64_ADDR32NB
    }

    // COFF Symbol Table (1 symbol = 18 bytes)
    coff.extend_from_slice(b".rsrc\0\0\0"); // Short Name
    push_u32(&mut coff, 0); // Value = 0 (start of section)
    push_u16(&mut coff, 1); // SectionNumber = 1
    push_u16(&mut coff, 0); // Type = 0
    coff.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC (3)
    coff.push(0); // NumberOfAuxSymbols = 0

    // Empty COFF String Table (4 bytes = length 4)
    push_u32(&mut coff, 4);

    coff
}

fn main() {
    println!("cargo:rerun-if-changed=assets/pimpid.ico");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=PIMPID_GITHUB_REPO");
    println!("cargo:rerun-if-env-changed=PIMPID_PAYLOAD_EXE");

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let embedded_exe_dest = out_dir.join("embedded_pimpid.exe");
    if let Ok(payload_src) = env::var("PIMPID_PAYLOAD_EXE") {
        let src_path = PathBuf::from(&payload_src);
        if src_path.exists() {
            println!("cargo:rerun-if-changed={}", src_path.display());
            fs::copy(&src_path, &embedded_exe_dest)
                .expect("Failed to stage PIMPID_PAYLOAD_EXE into OUT_DIR");
        } else {
            fs::write(&embedded_exe_dest, b"").expect("Failed to write placeholder payload");
        }
    } else {
        fs::write(&embedded_exe_dest, b"").expect("Failed to write placeholder payload");
    }

    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "windows" {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let ico_path = manifest_dir.join("assets").join("pimpid.ico");
    if !ico_path.exists() {
        return;
    }

    let ico_bytes = fs::read(&ico_path).expect("Failed to read assets/pimpid.ico");
    let pkg_ver = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let ver_bytes = build_version_info(&pkg_ver);

    // Manifest explicitly declares `asInvoker` (so Pimpid-Setup.exe never triggers Windows Installer UAC prompt!)
    // plus PerMonitorV2 DPI awareness and Common Controls v6 modern visual styles.
    let manifest_xml = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="amd64" name="Pimpid.App" type="win32"/>
  <description>Pimpid (พิมพ์ผิด)</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2,PerMonitor</dpiAwareness>
    </windowsSettings>
  </application>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#;

    let coff_bytes = build_coff_rsrc_object(&ico_bytes, &ver_bytes, manifest_xml.as_bytes());
    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    let obj_path = out_dir.join("pimpid_resources.o");
    fs::write(&obj_path, coff_bytes).expect("Failed to write pimpid_resources.o");

    // Pass directly to linker (excluded from `cargo test` harness only if needed; `rustc-link-arg-bins` links only binary targets!)
    println!("cargo:rustc-link-arg-bins={}", obj_path.display());
}
