//! Gives the program its icon, its manifest and what Explorer says about it.
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=res");
    let mut r = winresource::WindowsResource::new();
    r.set_icon("res/smooth.ico")
        .set_manifest_file("res/smooth.manifest")
        .set("ProductName", "Smooth")
        .set("FileDescription", "Smooth")
        .set("CompanyName", "Smooth contributors")
        .set("OriginalFilename", "smooth.exe")
        .set("InternalName", "smooth")
        .set("LegalCopyright", "Smooth contributors, GPL-3.0");
    if let Err(e) = r.compile() {
        // GNU/gnullvm toolchains without windres/rc.exe fall back to emitting a standard .res
        // binary directly so lld embeds the icon, manifest and version metadata anyway.
        if let Err(e2) = emit_res_fallback() {
            println!("cargo:warning=no icon: {e}; fallback failed: {e2}");
        }
    }
}

fn emit_res_fallback() -> Result<(), Box<dyn std::error::Error>> {
    let mut res = Vec::new();
    // Standard 32-byte null resource header required at the start of every .res file.
    res.extend_from_slice(&0u32.to_le_bytes()); // DataSize
    res.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0xFFFFu16.to_le_bytes());
    res.extend_from_slice(&0u16.to_le_bytes());
    res.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    res.extend_from_slice(&0u16.to_le_bytes()); // MemoryFlags
    res.extend_from_slice(&0u16.to_le_bytes()); // LanguageId
    res.extend_from_slice(&0u32.to_le_bytes()); // Version
    res.extend_from_slice(&0u32.to_le_bytes()); // Characteristics

    // 1. Icon (RT_ICON = 3, RT_GROUP_ICON = 14)
    let ico = std::fs::read("res/smooth.ico")?;
    if ico.len() < 6 {
        return Err("invalid ico header".into());
    }
    let count = u16::from_le_bytes([ico[4], ico[5]]) as usize;
    if ico.len() < 6 + count * 16 {
        return Err("truncated ico directory".into());
    }
    let mut group = Vec::with_capacity(6 + count * 14);
    group.extend_from_slice(&ico[0..6]);
    for i in 0..count {
        let entry = &ico[6 + i * 16..6 + (i + 1) * 16];
        let size = u32::from_le_bytes([entry[8], entry[9], entry[10], entry[11]]) as usize;
        let offset = u32::from_le_bytes([entry[12], entry[13], entry[14], entry[15]]) as usize;
        if offset + size > ico.len() {
            return Err("truncated ico image".into());
        }
        let icon_id = (i + 1) as u16;
        push_res(&mut res, 3, icon_id, &ico[offset..offset + size]);
        group.extend_from_slice(&entry[0..12]);
        group.extend_from_slice(&icon_id.to_le_bytes());
    }
    push_res(&mut res, 14, 1, &group);

    // 2. Manifest (RT_MANIFEST = 24, ID = 1)
    let manifest = std::fs::read("res/smooth.manifest")?;
    push_res(&mut res, 24, 1, &manifest);

    // 3. Version info (RT_VERSION = 16, ID = 1)
    let version = build_version_info();
    push_res(&mut res, 16, 1, &version);

    let out = PathBuf::from(std::env::var("OUT_DIR")?).join("smooth.res");
    std::fs::write(&out, &res)?;
    println!("cargo:rustc-link-arg={}", out.display());
    Ok(())
}

fn push_res(out: &mut Vec<u8>, type_id: u16, name_id: u16, data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); // DataSize
    out.extend_from_slice(&32u32.to_le_bytes()); // HeaderSize
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&type_id.to_le_bytes());
    out.extend_from_slice(&0xFFFFu16.to_le_bytes());
    out.extend_from_slice(&name_id.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // DataVersion
    out.extend_from_slice(&0x0030u16.to_le_bytes()); // MOVEABLE | PURE
    out.extend_from_slice(&0x0409u16.to_le_bytes()); // en-US
    out.extend_from_slice(&0u32.to_le_bytes()); // Version
    out.extend_from_slice(&0u32.to_le_bytes()); // Characteristics
    out.extend_from_slice(data);
    pad4(out);
}

fn pad4(v: &mut Vec<u8>) {
    while v.len() % 4 != 0 {
        v.push(0);
    }
}

fn utf16z(s: &str) -> Vec<u8> {
    let mut b = Vec::with_capacity((s.len() + 1) * 2);
    for u in s.encode_utf16() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    b.extend_from_slice(&0u16.to_le_bytes());
    b
}

fn ver_block(key: &str, wtype: u16, val_len_units: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend_from_slice(&0u16.to_le_bytes()); // wLength placeholder
    b.extend_from_slice(&val_len_units.to_le_bytes());
    b.extend_from_slice(&wtype.to_le_bytes());
    b.extend_from_slice(&utf16z(key));
    pad4(&mut b);
    b.extend_from_slice(value);
    for child in children {
        pad4(&mut b);
        b.extend_from_slice(child);
    }
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn build_version_info() -> Vec<u8> {
    let maj: u16 = std::env::var("CARGO_PKG_VERSION_MAJOR").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let min: u16 = std::env::var("CARGO_PKG_VERSION_MINOR").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let pat: u16 = std::env::var("CARGO_PKG_VERSION_PATCH").ok().and_then(|s| s.parse().ok()).unwrap_or(0);
    let ver_str = format!("{maj}.{min}.{pat}.0");
    let ms = ((maj as u32) << 16) | (min as u32);
    let ls = (pat as u32) << 16;

    // VS_FIXEDFILEINFO (52 bytes)
    let mut fixed = Vec::with_capacity(52);
    for v in [
        0xFEEF04BDu32, // dwSignature
        0x00010000,    // dwStrucVersion
        ms,            // dwFileVersionMS
        ls,            // dwFileVersionLS
        ms,            // dwProductVersionMS
        ls,            // dwProductVersionLS
        0x0000003F,    // dwFileFlagsMask
        0x00000000,    // dwFileFlags
        0x00040004,    // VOS_NT_WINDOWS32
        0x00000001,    // VFT_APP
        0x00000000,    // dwFileSubtype
        0x00000000,    // dwFileDateMS
        0x00000000,    // dwFileDateLS
    ] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }

    let entries: Vec<Vec<u8>> = [
        ("CompanyName", "Smooth contributors"),
        ("FileDescription", "Smooth"),
        ("FileVersion", ver_str.as_str()),
        ("InternalName", "smooth"),
        ("LegalCopyright", "Smooth contributors, GPL-3.0"),
        ("OriginalFilename", "smooth.exe"),
        ("ProductName", "Smooth"),
        ("ProductVersion", ver_str.as_str()),
    ]
    .into_iter()
    .map(|(k, v)| {
        let raw = utf16z(v);
        ver_block(k, 1, (raw.len() / 2) as u16, &raw, &[])
    })
    .collect();

    let string_table = ver_block("040904b0", 1, 0, &[], &entries);
    let string_file_info = ver_block("StringFileInfo", 1, 0, &[], &[string_table]);

    let trans = [0x09u8, 0x04, 0xb0, 0x04]; // 0x0409 (en-US), 0x04B0 (Unicode)
    let var = ver_block("Translation", 0, 4, &trans, &[]);
    let var_file_info = ver_block("VarFileInfo", 1, 0, &[], &[var]);

    ver_block("VS_VERSION_INFO", 0, 52, &fixed, &[string_file_info, var_file_info])
}
