//! Gives vitrine.exe its icon and the version details Explorer shows. The
//! resource file is written here in plain Rust, so that neither a resource
//! compiler nor a crate is needed.

use std::env;
use std::path::PathBuf;

const ICON_FILE: &str = "assets/vitrine.ico";
const PUBLISHER: &str = "GraysonMor31";

const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
/// US English, with Unicode strings.
const LANGUAGE: u16 = 0x0409;
const CODE_PAGE: u16 = 0x04b0;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICON_FILE}");
    // Only Microsoft's linker takes a .res file, and only Windows has them.
    if env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }

    let ico = std::fs::read(ICON_FILE).expect("assets/vitrine.ico");
    let mut resources = Vec::new();
    // A .res file opens with an empty entry.
    add(&mut resources, 0, 0, &[]);
    add_icon(&mut resources, &ico);
    add(&mut resources, RT_VERSION, 1, &version_info(version()));

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("vitrine.res");
    std::fs::write(&out, resources).expect("vitrine.res");
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

/// The version in Cargo.toml, as the four numbers Windows keeps.
fn version() -> [u16; 4] {
    let part = |name: &str| {
        let value = env::var(format!("CARGO_PKG_VERSION_{name}")).expect("a version");
        value.parse().expect("a version number")
    };
    [part("MAJOR"), part("MINOR"), part("PATCH"), 0]
}

fn pad(bytes: &mut Vec<u8>) {
    while !bytes.len().is_multiple_of(4) {
        bytes.push(0);
    }
}

/// Appends one resource entry.
fn add(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    let flags: u16 = if kind == 0 { 0 } else { 0x1030 };
    let language = if kind == 0 { 0 } else { LANGUAGE };
    out.extend((data.len() as u32).to_le_bytes());
    out.extend(32u32.to_le_bytes());
    for part in [0xffff, kind, 0xffff, id] {
        out.extend(part.to_le_bytes());
    }
    out.extend(0u32.to_le_bytes());
    out.extend(flags.to_le_bytes());
    out.extend(language.to_le_bytes());
    out.extend([0; 8]);
    out.extend(data);
    pad(out);
}

/// Each picture in the .ico becomes a resource of its own, and a directory
/// lists them.
fn add_icon(out: &mut Vec<u8>, ico: &[u8]) {
    let u16_at = |at: usize| u16::from_le_bytes([ico[at], ico[at + 1]]);
    let u32_at = |at: usize| u32::from_le_bytes([ico[at], ico[at + 1], ico[at + 2], ico[at + 3]]);
    let count = u16_at(4);

    let mut directory = ico[..6].to_vec();
    for number in 0..count {
        let entry = 6 + 16 * usize::from(number);
        let (size, offset) = (u32_at(entry + 8) as usize, u32_at(entry + 12) as usize);
        add(out, RT_ICON, number + 1, &ico[offset..offset + size]);
        // The same as in the file, but for an id in place of the offset.
        directory.extend(&ico[entry..entry + 12]);
        directory.extend((number + 1).to_le_bytes());
    }
    add(out, RT_GROUP_ICON, 1, &directory);
}

/// One block of a version resource: a named value with blocks inside it.
/// `text` marks a value made of characters, whose length is counted in them.
fn block(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut out = vec![0; 6];
    out.extend(wide(key));
    pad(&mut out);
    out.extend(value);
    for child in children {
        pad(&mut out);
        out.extend(child);
    }
    let value_length = if text { value.len() / 2 } else { value.len() };
    let header = [out.len() as u16, value_length as u16, u16::from(text)];
    for (at, part) in header.into_iter().enumerate() {
        out[at * 2..at * 2 + 2].copy_from_slice(&part.to_le_bytes());
    }
    out
}

/// UTF-16 with its closing nul.
fn wide(words: &str) -> Vec<u8> {
    words.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

fn version_info(version: [u16; 4]) -> Vec<u8> {
    let [major, minor, patch, build] = version.map(u32::from);
    let (high, low) = (major << 16 | minor, patch << 16 | build);
    let fixed: Vec<u8> = [
        0xfeef_04bd, // signature
        0x0001_0000, // structure version
        high,
        low,
        high,
        low,
        0x3f, // flags that are meaningful
        0,
        0x0004_0004, // 32-bit Windows
        1,           // an application
        0,
        0,
        0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();

    let number = format!("{major}.{minor}.{patch}");
    let strings: Vec<Vec<u8>> = [
        ("CompanyName", PUBLISHER),
        ("FileDescription", "Vitrine"),
        ("FileVersion", &number),
        ("InternalName", "vitrine"),
        ("OriginalFilename", "vitrine.exe"),
        ("ProductName", "Vitrine"),
        // With any suffix, such as -beta1, which the numbers cannot carry.
        ("ProductVersion", &env::var("CARGO_PKG_VERSION").expect("a version")),
    ]
    .into_iter()
    .map(|(key, value)| block(key, true, &wide(value), &[]))
    .collect();

    let table = block(&format!("{LANGUAGE:04x}{CODE_PAGE:04x}"), true, &[], &strings);
    let translation = [LANGUAGE.to_le_bytes(), CODE_PAGE.to_le_bytes()].concat();
    let children = [
        block("StringFileInfo", true, &[], &[table]),
        block("VarFileInfo", true, &[], &[block("Translation", false, &translation, &[])]),
    ];
    block("VS_VERSION_INFO", false, &fixed, &children)
}
