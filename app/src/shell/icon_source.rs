//! 从任务栏按钮的 AutomationId 提取**真实应用图标**（带 alpha，无背景）。
//!
//! 为什么要提取而不是截屏切片：截屏会连任务栏背景、悬停高亮、运行指示条一起切进来，
//! 放大后就是一个"带背景的方块"。真实图标自带 alpha，放大后干净、清晰，也能自由位移。
//!
//! 解析顺序（依次尝试）：
//! 0. AutomationId 形如 `{GUID}\rel\app.exe` → 把 GUID 展开成已知文件夹再当路径处理
//! 1. 绝对路径（`D:\...\Photoshop.exe`）→ 文件图标
//! 2. 打包应用（AUMID 含 `!`）→ 读 `AppxManifest.xml` 的 `Square44x44Logo`，取 **unplated** 资源
//! 3. AUMID → AppsFolder 按 `PKEY_AppUserModel_ID` 匹配后 `GetImage`
//! 4. 直接拼 `shell:AppsFolder\<AUMID>`；最后再用名字当 exe 名试一次
//!
//! 第 2 步单独存在的原因：`IShellItemImageFactory` 对 MSIX 应用返回的是 **plated** 版本
//! （把图标合成到应用底色方块上），而任务栏显示的是 unplated 变体。不单独处理，
//! 商店应用放大后就是一块带底色的磁贴，和原生观感完全不同。

use windows::core::{Interface, Result, PCWSTR, PWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Storage::Packaging::Appx::{
    GetPackagePathByFullName, GetPackagesByPackageFamily,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, HICON, DI_NORMAL};

use crate::ui::surface::IconImage;
use crate::util::{pcw, w};

/// 提取图标的目标尺寸（128 保证放大到 2× 仍然清晰）
pub const EXTRACT_PX: i32 = 128;

fn hbitmap_to_icon(hbmp: HBITMAP, want_w: i32, want_h: i32) -> Option<IconImage> {
    // IShellItemImageFactory::GetImage 返回的是 32bpp DIB section，
    // 用 GetObject 直接拿 bmBits 比 GetDIBits 可靠（后者对 DIB section 常返回 0 行）。
    unsafe {
        let mut bm = windows::Win32::Graphics::Gdi::BITMAP::default();
        let got = GetObjectW(
            HGDIOBJ(hbmp.0),
            std::mem::size_of::<windows::Win32::Graphics::Gdi::BITMAP>() as i32,
            Some(&mut bm as *mut _ as *mut core::ffi::c_void),
        );
        if got > 0 && !bm.bmBits.is_null() && bm.bmBitsPixel == 32 {
            let (sw, sh) = (bm.bmWidth, bm.bmHeight);
            if sw > 0 && sh != 0 {
                let stride = (sw * 4) as usize;
                let src = bm.bmBits as *const u8;
                let bottom_up = sh > 0;
                let height = sh.abs();
                let mut out = vec![0u8; (want_w * want_h * 4) as usize];
                for y in 0..want_h {
                    let sy = if bottom_up { height - 1 - y } else { y };
                    if sy < 0 || sy >= height {
                        continue;
                    }
                    // 按最近邻缩放到请求尺寸（GetImage 通常已返回请求尺寸）
                    let sx = ((y as f32) * (height as f32 / want_h as f32)) as i32;
                    let _ = sx;
                    let row_ptr = src.add(sy as usize * stride);
                    let di = (y * want_w * 4) as usize;
                    let copy_w = sw.min(want_w);
                    let mut tmp = vec![0u8; (copy_w * 4) as usize];
                    if sw == want_w {
                        std::ptr::copy_nonoverlapping(row_ptr, out.as_mut_ptr().add(di), stride);
                    } else {
                        for x in 0..copy_w {
                            let si = (x * 4) as usize;
                            let d = (x * 4) as usize;
                            tmp[d..d + 4].copy_from_slice(std::slice::from_raw_parts(
                                row_ptr.add(si),
                                4,
                            ));
                        }
                        out[di..di + copy_w as usize * 4].copy_from_slice(&tmp);
                    }
                }
                // PARGB → 直通 alpha 的判断与转换
                let premultiplied = out
                    .chunks_exact(4)
                    .take(4096)
                    .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
                if !premultiplied {
                    for p in out.chunks_exact_mut(4) {
                        let a = p[3] as u32;
                        if a == 0 {
                            continue;
                        }
                        for c in 0..3 {
                            p[c] = ((p[c] as u32 * 255) / a).min(255) as u8;
                        }
                    }
                }
                return Some(IconImage {
                    w: want_w,
                    h: want_h,
                    bgra: out,
                });
            }
        }

        // 回退：传统 GetDIBits（需要真实 DC）
        let screen = GetDC(None);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: want_w,
                biHeight: -want_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut buf = vec![0u8; (want_w * want_h * 4) as usize];
        let lines = GetDIBits(
            screen,
            hbmp,
            0,
            want_h as u32,
            Some(buf.as_mut_ptr() as *mut _),
            &bmi as *const _ as *mut _,
            DIB_RGB_COLORS,
        );
        let _ = ReleaseDC(None, screen);
        if lines == 0 {
            return None;
        }
        let premultiplied = buf
            .chunks_exact(4)
            .take(4096)
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3]);
        if !premultiplied {
            for p in buf.chunks_exact_mut(4) {
                let a = p[3] as u32;
                if a == 0 {
                    continue;
                }
                for c in 0..3 {
                    p[c] = ((p[c] as u32 * 255) / a).min(255) as u8;
                }
            }
        }
        Some(IconImage {
            w: want_w,
            h: want_h,
            bgra: buf,
        })
    }
}

fn from_shell_path(path: &str, px: i32) -> Option<IconImage> {
    let path_w = w(path);
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(pcw(&path_w), None).ok()?;
        let factory: IShellItemImageFactory = item.cast().ok()?;
        let hbmp = factory
            .GetImage(
                SIZE { cx: px, cy: px },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )
            .ok()?;
        let out = hbitmap_to_icon(hbmp, px, px);
        let _ = DeleteObject(HGDIOBJ(hbmp.0));
        out
    }
}

// AppsFolder 的 AUMID → IShellItem 映射，只建一次。
//
// 纯 AUMID（`MSEdge`、`Microsoft.VisualStudioCode`、`QQ` …）无法直接
// `shell:AppsFolder\<AUMID>` 解析，必须枚举 AppsFolder 再按 PKEY_AppUserModel_ID 匹配。
thread_local! {
    static APPS_FOLDER: std::cell::RefCell<Option<std::collections::HashMap<String, IShellItem>>> =
        const { std::cell::RefCell::new(None) };
}

fn build_appsfolder_map() -> std::collections::HashMap<String, IShellItem> {    use windows::Win32::Storage::EnhancedStorage::PKEY_AppUserModel_ID;
    let mut map = std::collections::HashMap::new();
    unsafe {
        let Ok(folder) = SHGetKnownFolderItem::<IShellItem>(&FOLDERID_AppsFolder, KF_FLAG_DEFAULT, None)
        else {
            return map;
        };
        let Ok(en) = folder.BindToHandler::<_, IEnumShellItems>(None, &BHID_EnumItems) else {
            return map;
        };
        loop {
            let mut batch: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if en.Next(&mut batch, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = batch[0].take() else { break };
            let Ok(item2) = item.cast::<IShellItem2>() else {
                continue;
            };
            let Ok(pw) = item2.GetString(&PKEY_AppUserModel_ID) else {
                continue;
            };
            let Ok(aumid) = pw.to_string() else {
                continue;
            };
            CoTaskMemFree(Some(pw.0 as *const _));
            if !aumid.is_empty() {
                map.insert(aumid, item);
            }
        }
    }
    map
}

/// 通过 AUMID 从 AppsFolder 取图标（懒加载映射表）
fn from_appsfolder(aumid: &str) -> Option<IconImage> {
    APPS_FOLDER.with(|cell| {
        if cell.borrow().is_none() {
            let started = std::time::Instant::now();
            let map = build_appsfolder_map();
            crate::logi!(
                "AppsFolder 索引完成: {} 项，耗时 {} ms",
                map.len(),
                started.elapsed().as_millis()
            );
            *cell.borrow_mut() = Some(map);
        }
        let dbg = std::env::var_os("BT_DEBUG_ICON").is_some();
        let borrow = cell.borrow();
        let Some(map) = borrow.as_ref() else {
            return None;
        };
        let Some(item) = map.get(aumid) else {
            if dbg {
                crate::logi!("[icon] {aumid} 不在 AppsFolder 索引中");
            }
            return None;
        };
        unsafe {
            let Ok(factory) = item.cast::<IShellItemImageFactory>() else {
                if dbg {
                    crate::logi!("[icon] {aumid} cast IShellItemImageFactory 失败");
                }
                return None;
            };
            match factory.GetImage(
                SIZE {
                    cx: EXTRACT_PX,
                    cy: EXTRACT_PX,
                },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            ) {
                Ok(hbmp) => {
                    let out = hbitmap_to_icon(hbmp, EXTRACT_PX, EXTRACT_PX);
                    let _ = DeleteObject(HGDIOBJ(hbmp.0));
                    if dbg {
                        crate::logi!(
                            "[icon] {aumid} GetImage ok={}",
                            out.is_some()
                        );
                    }
                    out
                }
                Err(e) => {
                    if dbg {
                        crate::logi!("[icon] {aumid} GetImage 失败: {e:?}");
                    }
                    None
                }
            }
        }
    })
}

// ---------- 打包应用（MSIX）：取 unplated 资源 ----------

/// 打包应用的安装目录。`C:\Program Files\WindowsApps` 本身禁止枚举，
/// 只能拿包族名去问 Appx API 要完整包名，再用完整包名换安装路径。
fn package_install_path(family: &str) -> Option<String> {
    let fam = w(family);
    unsafe {
        let (mut count, mut len) = (0u32, 0u32);
        let _ = GetPackagesByPackageFamily(pcw(&fam), &mut count, None, &mut len, None);
        if count == 0 || len == 0 {
            return None;
        }
        let mut names = PWSTR::null();
        let mut buf = vec![0u16; len as usize];
        let rc = GetPackagesByPackageFamily(
            pcw(&fam),
            &mut count,
            Some(&mut names),
            &mut len,
            Some(PWSTR(buf.as_mut_ptr())),
        );
        if rc != ERROR_SUCCESS || buf[0] == 0 {
            return None;
        }
        // 实测行为：完整包名是以 NUL 分隔、直接写在 `buffer` 里的，`packageFullNames`
        // 拿回来的指针等于 `buffer` 本身（不是指针数组），所以按序解析 buffer 即可。
        let mut fulls: Vec<String> = Vec::new();
        let mut i = 0usize;
        while i < buf.len() && fulls.len() < count as usize {
            let start = i;
            while i < buf.len() && buf[i] != 0 {
                i += 1;
            }
            if i > start {
                fulls.push(String::from_utf16_lossy(&buf[start..i]));
            }
            i += 1;
        }
        let full = fulls.into_iter().next()?;

        let full_w = w(&full);
        let mut plen = 0u32;
        let _ = GetPackagePathByFullName(pcw(&full_w), &mut plen, None);
        if plen == 0 {
            return None;
        }
        let mut pbuf = vec![0u16; plen as usize];
        let rc = GetPackagePathByFullName(pcw(&full_w), &mut plen, Some(PWSTR(pbuf.as_mut_ptr())));
        if rc != ERROR_SUCCESS {
            return None;
        }
        let n = pbuf.iter().position(|&c| c == 0).unwrap_or(pbuf.len());
        Some(String::from_utf16_lossy(&pbuf[..n]))
    }
}

/// 取 XML 里第一个 `name="value"` 的 value（AppxManifest 是机器生成的，格式稳定）
fn attr_value<'a>(xml: &'a str, name: &str) -> Option<&'a str> {
    let pat = format!("{name}=\"");
    let start = xml.find(&pat)? + pat.len();
    let rest = &xml[start..];
    let v = &rest[..rest.find('"')?];
    if v.is_empty() {
        None
    } else {
        Some(v)
    }
}

/// 在同目录下挑一个 unplated 资源。
///
/// 优先级：`_altform-unplated`（深色任务栏用的白色版）> `_altform-lightunplated`；
/// 同一档里取尺寸最大的那张（`targetsize-256` 通常存在，缩放后最清晰）。
fn pick_logo_asset(dir: &str, stem: &str) -> Option<String> {
    let stem_l = stem.to_ascii_lowercase();
    let mut best: Option<(u8, u32, String)> = None;
    for entry in std::fs::read_dir(dir).ok()? {
        let Ok(e) = entry else { continue };
        let name = e.file_name().to_string_lossy().to_string();
        let low = name.to_ascii_lowercase();
        if !low.starts_with(&stem_l) || !low.ends_with(".png") {
            continue;
        }
        let tier = if low.contains("altform-unplated") {
            2u8
        } else if low.contains("altform-lightunplated") {
            1u8
        } else {
            // 不带 altform 的就是 plated，和 IShellItemImageFactory 的结果一样，不用
            continue;
        };
        let size = parse_qualifier_size(&low).unwrap_or(44);
        if best
            .as_ref()
            .map(|(t, s, _)| (tier, size) > (*t, *s))
            .unwrap_or(true)
        {
            best = Some((tier, size, e.path().to_string_lossy().to_string()));
        }
    }
    best.map(|(_, _, p)| p)
}

fn parse_qualifier_size(low: &str) -> Option<u32> {
    let digits_after = |key: &str| -> Option<u32> {
        let i = low.find(key)? + key.len();
        low[i..]
            .split(|c: char| !c.is_ascii_digit())
            .next()
            .and_then(|s| s.parse::<u32>().ok())
    };
    digits_after("targetsize-").or_else(|| digits_after("scale-").map(|s| s * 44 / 100))
}

/// 打包应用：按 AppxManifest 的 `Square44x44Logo` 取 unplated 资源并解码。
fn from_package_assets(aumid: &str, px: i32) -> Option<IconImage> {
    let (family, _) = aumid.split_once('!')?;
    let install = package_install_path(family)?;
    let manifest = std::fs::read_to_string(format!("{install}\\AppxManifest.xml")).ok()?;
    let logo = attr_value(&manifest, "Square44x44Logo")?;
    let rel = logo.replace('/', "\\");
    let (dir_rel, file) = match rel.rsplit_once('\\') {
        Some((d, f)) => (d.to_string(), f.to_string()),
        None => (String::new(), rel.clone()),
    };
    let stem = file
        .trim_end_matches(".png")
        .trim_end_matches(".PNG")
        .to_string();
    let dir = if dir_rel.is_empty() {
        install
    } else {
        format!("{install}\\{dir_rel}")
    };
    let png = pick_logo_asset(&dir, &stem)?;
    crate::logi!("[icon] {aumid} 使用 unplated 资源 {png}");
    load_png(&png, px)
}

/// 用 WIC 解码 PNG（保留 alpha），等比缩进 `px`×`px` 的方形画布。
fn load_png(path: &str, px: i32) -> Option<IconImage> {
    if px <= 0 {
        return None;
    }
    let path_w = w(path);
    unsafe {
        let factory: IWICImagingFactory =
            CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
        let decoder = factory
            .CreateDecoderFromFilename(
                pcw(&path_w),
                None,
                GENERIC_READ,
                WICDecodeMetadataCacheOnDemand,
            )
            .ok()?;
        let frame = decoder.GetFrame(0).ok()?;
        let conv = factory.CreateFormatConverter().ok()?;
        conv.Initialize(
            &frame,
            &GUID_WICPixelFormat32bppBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;

        let (mut sw, mut sh) = (0u32, 0u32);
        conv.GetSize(&mut sw, &mut sh).ok()?;
        if sw == 0 || sh == 0 {
            return None;
        }
        let scale = px as f32 / sw.max(sh) as f32;
        let tw = ((sw as f32 * scale).round() as u32).clamp(1, px as u32);
        let th = ((sh as f32 * scale).round() as u32).clamp(1, px as u32);

        let scaler = factory.CreateBitmapScaler().ok()?;
        scaler
            .Initialize(&conv, tw, th, WICBitmapInterpolationModeFant)
            .ok()?;
        let mut src = vec![0u8; (tw * th * 4) as usize];
        scaler
            .CopyPixels(std::ptr::null(), tw * 4, &mut src)
            .ok()?;

        let mut out = vec![0u8; (px * px * 4) as usize];
        let ox = (px - tw as i32) / 2;
        let oy = (px - th as i32) / 2;
        for y in 0..th as i32 {
            let dy = y + oy;
            if dy < 0 || dy >= px {
                continue;
            }
            for x in 0..tw as i32 {
                let dx = x + ox;
                if dx < 0 || dx >= px {
                    continue;
                }
                let si = ((y as u32 * tw + x as u32) * 4) as usize;
                let di = ((dy * px + dx) * 4) as usize;
                out[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
        Some(IconImage {
            w: px,
            h: px,
            bgra: out,
        })
    }
}

/// 图标已提取完毕、缓存进本地后调用：释放 AppsFolder 的 IShellItem 映射。
/// 这些 COM 对象会拖住 shell 的图标缓存/资源，长期驻留会让内存明显偏高。
pub fn release_appsfolder_cache() {
    APPS_FOLDER.with(|cell| {
        *cell.borrow_mut() = None;
    });
}

/// 从 `Appid: xxx` 的 AutomationId 提取图标
pub fn load(appid: &str) -> Option<IconImage> {
    let raw = appid
        .strip_prefix("Appid: ")
        .or_else(|| appid.strip_prefix("Appid:"))
        .unwrap_or(appid)
        .trim();
    if raw.is_empty() {
        return None;
    }
    let dbg = std::env::var_os("BT_DEBUG_ICON").is_some();

    // 0) `{GUID}\相对\路径.exe` → 展开成绝对路径（任务栏对 Program Files 等用这种写法）
    if let Some(expanded) = expand_known_folder(raw) {
        if dbg {
            crate::logi!("[icon] {raw} -> known-folder {expanded}");
        }
        if let Some(icon) = from_shell_path(&expanded, EXTRACT_PX) {
            return Some(icon);
        }
        if let Some(icon) = from_exe(&expanded) {
            return Some(icon);
        }
    }

    // 1) 绝对路径（含盘符或 UNC）
    let is_path = raw.len() > 2
        && (raw.as_bytes()[1] == b':'
            || raw.starts_with("\\\\")
            || raw.to_ascii_lowercase().ends_with(".exe"));
    if is_path {
        if let Some(icon) = from_shell_path(raw, EXTRACT_PX) {
            return Some(icon);
        }
        if let Some(icon) = from_exe(raw) {
            return Some(icon);
        }
        if dbg {
            crate::logi!("[icon] {raw} 路径提取失败");
        }
    }

    // 2) 打包应用（AUMID 含 `!`）→ 走 AppxManifest 取 unplated 资源，
    //    否则 AppsFolder 的 GetImage 会给带底色的 plated 磁贴
    if raw.contains('!') {
        if let Some(icon) = from_package_assets(raw, EXTRACT_PX) {
            return Some(icon);
        }
        if dbg {
            crate::logi!("[icon] {raw} 打包资源未命中，回退 AppsFolder");
        }
    }

    // 3) AUMID → AppsFolder 索引（纯 AUMID 只能用这条路）
    if let Some(icon) = from_appsfolder(raw) {
        return Some(icon);
    }
    if dbg {
        crate::logi!("[icon] {raw} AppsFolder 未命中");
    }

    // 4) 直接拼 shell:AppsFolder 路径（对部分快捷方式有效）
    for candidate in [
        format!("shell:AppsFolder\\{raw}"),
        format!("shell:AppsFolder\\{raw}!App"),
    ] {
        if let Some(icon) = from_shell_path(&candidate, EXTRACT_PX) {
            return Some(icon);
        }
    }

    // 5) 名字本身可能就是可执行文件名（如 MSEdge）
    if let Some(icon) = from_exe(raw) {
        return Some(icon);
    }

    if dbg {
        crate::logi!("[icon] {raw} 全部路径失败");
    }
    None
}

/// 把 `{GUID}\rest\app.exe` 展开成 `C:\Program Files\rest\app.exe`
fn expand_known_folder(raw: &str) -> Option<String> {
    let rest = raw.strip_prefix('{')?;
    let end = rest.find('}')?;
    let guid_str = &rest[..end];
    let tail = rest[end + 1..].trim_start_matches('\\');
    let guid = parse_guid(guid_str)?;
    unsafe {
        let pw = SHGetKnownFolderPath(&guid, KF_FLAG_DEFAULT, None).ok()?;
        let base = pw.to_string().ok()?;
        CoTaskMemFree(Some(pw.0 as *const _));
        if tail.is_empty() {
            Some(base)
        } else {
            Some(format!("{base}\\{tail}"))
        }
    }
}

fn parse_guid(s: &str) -> Option<windows::core::GUID> {
    // 8-4-4-4-12
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5
        || parts[0].len() != 8
        || parts[1].len() != 4
        || parts[2].len() != 4
        || parts[3].len() != 4
        || parts[4].len() != 12
    {
        return None;
    }
    let d1 = u32::from_str_radix(parts[0], 16).ok()?;
    let d2 = u16::from_str_radix(parts[1], 16).ok()?;
    let d3 = u16::from_str_radix(parts[2], 16).ok()?;
    let mut d4 = [0u8; 8];
    let b4 = u16::from_str_radix(parts[3], 16).ok()?.to_be_bytes();
    d4[0] = b4[0];
    d4[1] = b4[1];
    for i in 0..6 {
        d4[2 + i] = u8::from_str_radix(&parts[4][i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(windows::core::GUID {
        data1: d1,
        data2: d2,
        data3: d3,
        data4: d4,
    })
}

/// 用 SHDefExtractIcon 直接从一个文件取大图标（AppsFolder 不可用时的兜底）
fn from_exe(path: &str) -> Option<IconImage> {
    let path_w = w(path);
    unsafe {
        let mut hicon = HICON::default();
        let hr = SHDefExtractIconW(
            pcw(&path_w),
            0,
            0,
            Some(&mut hicon),
            None,
            EXTRACT_PX as u32 | ((EXTRACT_PX as u32) << 16),
        );
        if hr.is_err() {
            return None;
        }
        let img = hicon_to_image(hicon, EXTRACT_PX);
        let _ = DestroyIcon(hicon);
        img
    }
}

fn hicon_to_image(hicon: HICON, px: i32) -> Option<IconImage> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px,
                biHeight: -px,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        std::ptr::write_bytes(bits as *mut u8, 0, (px * px * 4) as usize);
        let _ = DrawIconEx(mem, 0, 0, hicon, px, px, 0, None, DI_NORMAL);
        let raw = std::slice::from_raw_parts(bits as *const u8, (px * px * 4) as usize).to_vec();
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        Some(IconImage {
            w: px,
            h: px,
            bgra: raw,
        })
    }
}

/// 名称是否像已解析过的图标缓存键（避免重复提取）
pub fn is_valid_appid(appid: &str) -> bool {
    !appid.trim().is_empty()
}

#[allow(dead_code)]
fn _unused(_: PCWSTR, _: Result<()>) {}
