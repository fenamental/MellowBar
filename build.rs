// Embeds `assets/app.ico` as the executable's icon resource.
//
// The toolchain here is `x86_64-pc-windows-gnu` without windres/rc, so the
// resource object is written directly in COFF format (a `.rsrc` section with
// the icon images and their RT_GROUP_ICON), then handed to the linker.

use std::fs;
use std::path::PathBuf;

fn u16le(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_le_bytes());
}

fn u32le(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_le_bytes());
}

struct Entry {
    w: u8,
    h: u8,
    colors: u8,
    res: u8,
    planes: u16,
    bits: u16,
    data: Vec<u8>,
}

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    let out = match std::env::var("OUT_DIR") {
        Ok(v) => PathBuf::from(v),
        Err(_) => return,
    };
    let ico = match fs::read("assets/app.ico") {
        Ok(b) => b,
        Err(_) => return,
    };
    if ico.len() < 6 {
        return;
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut entries = Vec::new();
    for i in 0..count {
        let o = 6 + i * 16;
        if o + 16 > ico.len() {
            return;
        }
        let w = ico[o];
        let h = ico[o + 1];
        let colors = ico[o + 2];
        let res = ico[o + 3];
        let planes = u16::from_le_bytes([ico[o + 4], ico[o + 5]]);
        let bits = u16::from_le_bytes([ico[o + 6], ico[o + 7]]);
        let size = u32::from_le_bytes([ico[o + 8], ico[o + 9], ico[o + 10], ico[o + 11]]) as usize;
        let off = u32::from_le_bytes([ico[o + 12], ico[o + 13], ico[o + 14], ico[o + 15]]) as usize;
        if off + size > ico.len() {
            return;
        }
        entries.push(Entry {
            w,
            h,
            colors,
            res,
            planes,
            bits,
            data: ico[off..off + size].to_vec(),
        });
    }
    if entries.is_empty() {
        return;
    }

    // RT_GROUP_ICON payload: GRPICONDIR with nID references to RT_ICON ids.
    let mut group = Vec::new();
    u16le(&mut group, 0);
    u16le(&mut group, 1);
    u16le(&mut group, count as u16);
    for (i, e) in entries.iter().enumerate() {
        group.push(e.w);
        group.push(e.h);
        group.push(e.colors);
        group.push(e.res);
        u16le(&mut group, e.planes);
        u16le(&mut group, e.bits);
        u32le(&mut group, e.data.len() as u32);
        u16le(&mut group, (i + 1) as u16);
    }

    let n = entries.len() as u32;
    let root_off = 0u32;
    let icon_dir_off = 32u32;
    let group_type_dir_off = icon_dir_off + 16 + n * 8;
    let group_id_dir_off = group_type_dir_off + 16 + 8;
    let icon_de_off = group_id_dir_off + 16 + 8;
    let group_de_off = icon_de_off + n * 16;
    let group_data_off = (group_de_off + 16 + 3) & !3;
    let mut cur = group_data_off + group.len() as u32;
    cur = (cur + 3) & !3;
    let mut icon_data_offs = Vec::new();
    for e in &entries {
        icon_data_offs.push(cur);
        cur += e.data.len() as u32;
        cur = (cur + 3) & !3;
    }
    let total = cur as usize;
    let mut s = vec![0u8; total];
    let put32 = |s: &mut Vec<u8>, o: usize, v: u32| s[o..o + 4].copy_from_slice(&v.to_le_bytes());

    // Root: types 3 (RT_ICON) and 14 (RT_GROUP_ICON), sorted by id.
    s[14..16].copy_from_slice(&2u16.to_le_bytes());
    put32(&mut s, 16, 3);
    put32(&mut s, 20, icon_dir_off | 0x8000_0000);
    put32(&mut s, 24, 14);
    put32(&mut s, 28, group_type_dir_off | 0x8000_0000);

    // RT_ICON directory: ids 1..=n.
    s[icon_dir_off as usize + 14..icon_dir_off as usize + 16]
        .copy_from_slice(&(n as u16).to_le_bytes());
    for i in 0..n as usize {
        let eo = icon_dir_off as usize + 16 + i * 8;
        put32(&mut s, eo, (i + 1) as u32);
        put32(&mut s, eo + 4, icon_de_off + (i as u32) * 16);
    }

    // RT_GROUP_ICON -> id 1.
    s[group_type_dir_off as usize + 14..group_type_dir_off as usize + 16]
        .copy_from_slice(&1u16.to_le_bytes());
    let eo = group_type_dir_off as usize + 16;
    put32(&mut s, eo, 1);
    put32(&mut s, eo + 4, group_id_dir_off | 0x8000_0000);
    s[group_id_dir_off as usize + 14..group_id_dir_off as usize + 16]
        .copy_from_slice(&1u16.to_le_bytes());
    let eo = group_id_dir_off as usize + 16;
    put32(&mut s, eo, 1);
    put32(&mut s, eo + 4, group_de_off);

    // IMAGE_RESOURCE_DATA_ENTRY for each icon image and the group.
    for i in 0..n as usize {
        let de = icon_de_off as usize + i * 16;
        put32(&mut s, de, icon_data_offs[i]);
        put32(&mut s, de + 4, entries[i].data.len() as u32);
    }
    let de = group_de_off as usize;
    put32(&mut s, de, group_data_off);
    put32(&mut s, de + 4, group.len() as u32);

    let go = group_data_off as usize;
    s[go..go + group.len()].copy_from_slice(&group);
    for (i, e) in entries.iter().enumerate() {
        let o = icon_data_offs[i] as usize;
        s[o..o + e.data.len()].copy_from_slice(&e.data);
    }

    // COFF object with a single `.rsrc` section. The data entries' RVAs are
    // section-relative in the object and get ADDR32NB relocations against the
    // `.rsrc` section symbol, so the linker turns them into real RVAs (exactly
    // what windres emits for resources).
    let raw_size = s.len();
    let reloc_count = entries.len() + 1;
    let reloc_off = (60 + raw_size + 3) & !3;
    let relocs_size = reloc_count * 10;
    let sym_off = (reloc_off + relocs_size + 3) & !3;

    let mut obj = Vec::new();
    u16le(&mut obj, 0x8664); // IMAGE_FILE_HEADER
    u16le(&mut obj, 1); // NumberOfSections
    u32le(&mut obj, 0); // TimeDateStamp
    u32le(&mut obj, sym_off as u32); // PointerToSymbolTable
    u32le(&mut obj, 2); // NumberOfSymbols (section symbol + aux record)
    u16le(&mut obj, 0); // SizeOfOptionalHeader
    u16le(&mut obj, 0); // Characteristics
    obj.extend_from_slice(b".rsrc\0\0\0"); // IMAGE_SECTION_HEADER
    u32le(&mut obj, 0); // VirtualSize
    u32le(&mut obj, 0); // VirtualAddress
    u32le(&mut obj, raw_size as u32); // SizeOfRawData
    u32le(&mut obj, 60); // PointerToRawData
    u32le(&mut obj, reloc_off as u32); // PointerToRelocations
    u32le(&mut obj, 0); // PointerToLinenumbers
    u16le(&mut obj, reloc_count as u16); // NumberOfRelocations
    u16le(&mut obj, 0); // NumberOfLinenumbers
    u32le(&mut obj, 0x4000_0040); // INITIALIZED_DATA | MEM_READ
    obj.extend_from_slice(&s);
    while obj.len() < reloc_off {
        obj.push(0);
    }
    // IMAGE_REL_AMD64_ADDR32NB (3) on every data entry OffsetToData.
    for i in 0..entries.len() {
        u32le(&mut obj, icon_de_off + i as u32 * 16);
        u32le(&mut obj, 0); // section symbol index
        u16le(&mut obj, 3);
    }
    u32le(&mut obj, group_de_off);
    u32le(&mut obj, 0);
    u16le(&mut obj, 3);
    while obj.len() < sym_off {
        obj.push(0);
    }
    // Section symbol.
    obj.extend_from_slice(b".rsrc\0\0\0");
    u32le(&mut obj, 0); // Value
    u16le(&mut obj, 1); // SectionNumber
    u16le(&mut obj, 0); // Type
    obj.push(3); // StorageClass = IMAGE_SYM_CLASS_STATIC
    obj.push(1); // NumberOfAuxSymbols
    // Auxiliary section definition.
    u32le(&mut obj, raw_size as u32);
    u16le(&mut obj, reloc_count as u16);
    u16le(&mut obj, 0);
    u32le(&mut obj, 0);
    u16le(&mut obj, 0);
    obj.push(0);
    obj.extend_from_slice(&[0, 0, 0]);

    let path = out.join("appicon.o");
    if fs::write(&path, &obj).is_ok() {
        println!("cargo:rustc-link-arg={}", path.display());
    }
    let _ = root_off;
}
