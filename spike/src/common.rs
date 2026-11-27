use std::path::PathBuf;

use windows::core::PCWSTR;
use windows::Win32::System::Registry::{
    RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcw(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

pub fn out_dir() -> PathBuf {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("out");
    std::fs::create_dir_all(&p).ok();
    p
}

pub fn save(name: &str, text: &str) {
    let p = out_dir().join(name);
    std::fs::write(&p, text).ok();
    println!("[saved] {}", p.display());
}

pub struct Log {
    pub name: &'static str,
    pub lines: Vec<String>,
}

impl Log {
    pub fn new(name: &'static str) -> Self {
        Self { name, lines: Vec::new() }
    }

    pub fn line(&mut self, s: String) {
        println!("{s}");
        self.lines.push(s);
    }

    pub fn kv(&mut self, k: &str, v: impl std::fmt::Display) {
        self.line(format!("{k}: {v}"));
    }

    pub fn finish(&self) {
        save(&format!("{}.log", self.name), &self.lines.join("\r\n"));
    }
}

pub fn reg_u32(sub: &str, val: &str) -> Option<u32> {
    let sub_v = w(sub);
    let val_v = w(val);
    let mut data: u32 = 0;
    let mut cb: u32 = 4;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            pcw(&sub_v),
            pcw(&val_v),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut cb),
        )
    };
    if rc.is_ok() {
        Some(data)
    } else {
        None
    }
}

pub fn reg_string(sub: &str, val: &str) -> Option<String> {
    let sub_v = w(sub);
    let val_v = w(val);
    let mut cb: u32 = 0;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            pcw(&sub_v),
            pcw(&val_v),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut cb),
        )
    };
    if rc.is_err() || cb == 0 {
        return None;
    }
    let mut buf = vec![0u16; (cb as usize / 2) + 2];
    let mut cb2 = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            pcw(&sub_v),
            pcw(&val_v),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut cb2),
        )
    };
    if rc.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

pub fn expand_env(s: &str) -> String {
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    let src = w(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(pcw(&src), Some(&mut buf[..])) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    String::from_utf16_lossy(&buf[..(n as usize).saturating_sub(1)])
}

pub const ADVANCED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";
pub const PERSONALIZE_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
pub const DWM_KEY: &str = r"Software\Microsoft\Windows\DWM";
pub const RECYCLE_CLSID: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\CLSID\{645FF040-5081-101B-9F08-00AA002F954E}\DefaultIcon";

pub fn hex_dump_preview(bytes: &[u8], n: usize) -> String {
    bytes
        .iter()
        .take(n)
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

/// 32bpp BGRA 位图写入 BMP（top-down，写负高度）。
pub fn write_bmp(name: &str, width: u32, height: u32, bgra: &[u8]) {
    let row = (width * 4) as usize;
    assert!(bgra.len() >= row * height as usize);
    let file_size = 14 + 40 + row * height as usize;
    let mut out = Vec::with_capacity(file_size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(file_size as u32).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(54u32).to_le_bytes());
    out.extend_from_slice(&(40u32).to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(-(height as i32)).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&32u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
    out.extend_from_slice(&((row * height as usize) as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&bgra[..row * height as usize]);
    let p = out_dir().join(name);
    std::fs::write(&p, out).ok();
    println!("[saved] {}", p.display());
}

/// 统计数据：非全透明像素数、平均 RGB、简单校验和
pub struct Stats {
    pub opaque: usize,
    pub mean: [u32; 3],
    pub sum: u64,
}

pub fn stats_bgra(bgra: &[u8]) -> Stats {
    let mut opaque = 0usize;
    let mut acc = [0u64; 3];
    let mut sum: u64 = 0;
    for px in bgra.chunks_exact(4) {
        let (b, g, r, a) = (px[0] as u64, px[1] as u64, px[2] as u64, px[3] as u64);
        if a > 8 {
            opaque += 1;
            acc[0] += r;
            acc[1] += g;
            acc[2] += b;
        }
        sum = sum.wrapping_mul(31).wrapping_add(r * 3 + g * 5 + b * 7 + a);
    }
    let d = opaque.max(1) as u64;
    Stats {
        opaque,
        mean: [(acc[0] / d) as u32, (acc[1] / d) as u32, (acc[2] / d) as u32],
        sum,
    }
}
