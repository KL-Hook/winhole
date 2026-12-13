use std::{env, fs, path::PathBuf};

fn align(buf: &mut Vec<u8>) {
    buf.resize(buf.len().next_multiple_of(4), 0);
}

// 直接写入 Win32 RES，避免交叉编译时依赖宿主机的 rc.exe。
fn resource(out: &mut Vec<u8>, kind: u16, id: u16, data: &[u8]) {
    for n in [
        data.len() as u32,
        32,
        0xffff | (kind as u32) << 16,
        0xffff | (id as u32) << 16,
        0,
        if kind == 0 { 0 } else { 0x30 },
        0,
        0,
    ] {
        out.extend(n.to_le_bytes());
    }
    out.extend(data);
    align(out);
}

// 版本块的字符串长度按 UTF-16 单元计，二进制值按字节计。
fn block(key: &str, text: bool, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let len = if text { value.len() / 2 } else { value.len() };
    let mut buf = vec![0, 0];
    buf.extend((len as u16).to_le_bytes());
    buf.extend(u16::from(text).to_le_bytes());
    buf.extend(wide(key));
    align(&mut buf);
    buf.extend(value);
    for child in children {
        align(&mut buf);
        buf.extend(child);
    }
    let size = u16::try_from(buf.len()).unwrap();
    buf[..2].copy_from_slice(&size.to_le_bytes());
    buf
}

fn wide(s: &str) -> Vec<u8> {
    s.encode_utf16()
        .chain([0])
        .flat_map(u16::to_le_bytes)
        .collect()
}

fn version() -> Vec<u8> {
    let [major, minor, patch] = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
    ]
    .map(|s| u32::from(s.parse::<u16>().unwrap()));
    let hi = major << 16 | minor;
    let lo = patch << 16;
    let fixed: Vec<_> = [
        0xfeef04bd, 0x10000, hi, lo, hi, lo, 0x3f, 0, 0x40004, 1, 0, 0, 0,
    ]
    .into_iter()
    .flat_map(u32::to_le_bytes)
    .collect();
    let fields = [
        ("CompanyName", "KL-Hook"),
        ("ProductName", "WinHole"),
        ("FileDescription", "WinHole - 窗口开孔与实时预览"),
        ("FileVersion", env!("CARGO_PKG_VERSION")),
        ("ProductVersion", env!("CARGO_PKG_VERSION")),
        ("InternalName", "winhole"),
        ("OriginalFilename", "winhole.exe"),
        ("LegalCopyright", "© WinHole contributors"),
    ]
    .map(|(k, v)| block(k, true, &wide(v), &[]));
    let table = block("080404B0", true, &[], &fields);
    let trans = block("Translation", false, &[4, 8, 0xb0, 4], &[]);
    block(
        "VS_VERSION_INFO",
        false,
        &fixed,
        &[
            block("StringFileInfo", true, &[], &[table]),
            block("VarFileInfo", true, &[], &[trans]),
        ],
    )
}

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").unwrap() != "windows" {
        return;
    }
    let mut out = Vec::new();
    resource(&mut out, 0, 0, &[]);
    resource(&mut out, 16, 1, &version());
    resource(&mut out, 24, 1, include_bytes!("winhole.manifest"));
    // ICO 目录中的文件偏移在 RT_GROUP_ICON 中替换为 RT_ICON 编号。
    let ico = include_bytes!("winhole.ico");
    let mut group = ico[..6].to_vec();
    let count = u16::from_le_bytes([ico[4], ico[5]]);
    for (id, entry) in (1..=count).zip(ico[6..].as_chunks::<16>().0) {
        let size = u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize;
        let start = u32::from_le_bytes(entry[12..16].try_into().unwrap()) as usize;
        resource(&mut out, 3, id, &ico[start..start + size]);
        group.extend(&entry[..12]);
        group.extend(id.to_le_bytes());
    }
    resource(&mut out, 14, 101, &group);
    let path = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("winhole.res");
    fs::write(&path, out).unwrap();
    println!("cargo:rustc-link-arg-bin=winhole=/MANIFEST:NO");
    println!("cargo:rustc-link-arg-bin=winhole={}", path.display());
}
