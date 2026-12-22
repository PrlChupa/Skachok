//! Собирает объектный файл COFF с ресурсами (иконка, манифест, версия),
//! чтобы не требовались windres или rc.exe.
use std::{env, fs, path::Path};

fn p16(v: &mut Vec<u8>, x: u16) { v.extend(x.to_le_bytes()) }
fn p32(v: &mut Vec<u8>, x: u32) { v.extend(x.to_le_bytes()) }
fn align(v: &mut Vec<u8>) { while v.len() % 4 != 0 { v.push(0) } }

/// Узел VERSIONINFO: заголовок, ключ, значение, вложенные узлы.
fn ver(key: &str, text: bool, value: &[u8], vlen: u16, kids: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0, 0];
    p16(&mut b, vlen);
    p16(&mut b, text as u16);
    for c in key.encode_utf16().chain([0]) { p16(&mut b, c) }
    align(&mut b);
    b.extend(value);
    for k in kids { align(&mut b); b.extend(k) }
    let n = b.len() as u16;
    b[..2].copy_from_slice(&n.to_le_bytes());
    b
}

fn version_info() -> Vec<u8> {
    let v: Vec<u32> = env::var("CARGO_PKG_VERSION").unwrap().split('.').map(|x| x.parse().unwrap()).collect();
    let (ms, ls) = (v[0] << 16 | v[1], v[2] << 16);
    let mut fixed = vec![];
    for x in [0xFEEF04BD, 0x10000, ms, ls, ms, ls, 0x3F, 0, 0x40004, 1, 0, 0, 0] { p32(&mut fixed, x) }
    let s = |k: &str, t: &str| {
        let w: Vec<u16> = t.encode_utf16().chain([0]).collect();
        ver(k, true, &w.iter().flat_map(|c| c.to_le_bytes()).collect::<Vec<_>>(), w.len() as u16, &[])
    };
    let ver_s = env::var("CARGO_PKG_VERSION").unwrap();
    let table = ver("041904B0", true, &[], 0, &[
        s("FileDescription", "Skachok"), s("ProductName", "Skachok"),
        s("OriginalFilename", "Skachok.exe"), s("FileVersion", &ver_s), s("ProductVersion", &ver_s),
    ]);
    ver("VS_VERSION_INFO", false, &fixed, 52, &[
        ver("StringFileInfo", true, &[], 0, &[table]),
        ver("VarFileInfo", true, &[], 0, &[ver("Translation", false, &[0x19, 4, 0xB0, 4], 4, &[])]),
    ])
}

fn main() {
    println!("cargo:rerun-if-changed=assets");
    println!("cargo:rerun-if-changed=build.rs");
    let ico = fs::read("assets/icon.ico").unwrap();
    let n = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    let mut icons = vec![];
    let mut group = ico[..6].to_vec();
    for i in 0..n {
        let e = &ico[6 + 16 * i..22 + 16 * i];
        let len = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
        let off = u32::from_le_bytes(e[12..16].try_into().unwrap()) as usize;
        icons.push((i as u32 + 1, ico[off..off + len].to_vec()));
        group.extend(&e[..12]);
        p16(&mut group, i as u16 + 1);
    }
    // тип -> [(id, данные)], типы по возрастанию
    let tree: Vec<(u32, Vec<(u32, Vec<u8>)>)> = vec![
        (3, icons),
        (14, vec![(1, group)]),
        (16, vec![(1, version_info())]),
        (24, vec![(1, fs::read("assets/app.manifest").unwrap())]),
    ];

    let leaves: usize = tree.iter().map(|t| t.1.len()).sum();
    let types_at = 16 + 8 * tree.len();
    let langs_at = types_at + tree.iter().map(|t| 16 + 8 * t.1.len()).sum::<usize>();
    let entries_at = langs_at + 24 * leaves;
    let data_at = entries_at + 16 * leaves;

    let dir = |b: &mut Vec<u8>, count: usize| { p32(b, 0); p32(b, 0); p32(b, 0); p16(b, 0); p16(b, count as u16) };
    let mut s = vec![];
    dir(&mut s, tree.len());
    let mut at = types_at;
    for (id, items) in &tree {
        p32(&mut s, *id);
        p32(&mut s, at as u32 | 0x8000_0000);
        at += 16 + 8 * items.len();
    }
    let mut leaf = 0;
    for (_, items) in &tree {
        dir(&mut s, items.len());
        for (id, _) in items {
            p32(&mut s, *id);
            p32(&mut s, (langs_at + 24 * leaf) as u32 | 0x8000_0000);
            leaf += 1;
        }
    }
    for i in 0..leaves {
        dir(&mut s, 1);
        p32(&mut s, 1033);
        p32(&mut s, (entries_at + 16 * i) as u32);
    }
    let mut data = vec![];
    let mut relocs = vec![];
    for (_, d) in tree.iter().flat_map(|t| &t.1) {
        while data.len() % 8 != 0 { data.push(0) }
        relocs.push(s.len() as u32);
        p32(&mut s, (data_at + data.len()) as u32);
        p32(&mut s, d.len() as u32);
        p32(&mut s, 0);
        p32(&mut s, 0);
        data.extend(d);
    }
    s.extend(data);
    align(&mut s);

    let mut o = vec![];
    let raw = 20 + 40;
    let rel = raw + s.len();
    p16(&mut o, 0x8664); p16(&mut o, 1); p32(&mut o, 0);
    p32(&mut o, (rel + 10 * relocs.len()) as u32); p32(&mut o, 1); p16(&mut o, 0); p16(&mut o, 0);
    o.extend(b".rsrc\0\0\0");
    for x in [0, 0, s.len() as u32, raw as u32, rel as u32, 0] { p32(&mut o, x) }
    p16(&mut o, relocs.len() as u16); p16(&mut o, 0); p32(&mut o, 0x4030_0040);
    o.extend(s);
    for r in relocs { p32(&mut o, r); p32(&mut o, 0); p16(&mut o, 3) } // ADDR32NB
    o.extend(b".rsrc\0\0\0");
    p32(&mut o, 0); p16(&mut o, 1); p16(&mut o, 0); o.push(3); o.push(0);
    p32(&mut o, 4); // пустая таблица строк

    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("resources.o");
    fs::write(&out, o).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}
