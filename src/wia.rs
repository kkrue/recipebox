//! Scanning through a scanner's own Windows driver (WIA), for the ones that
//! don't speak eSCL and the ones on a USB cable. If "Windows Fax and Scan" can
//! use it, so can this. (Recipe Box and FlatterScan have the same file: keep
//! the two alike.)
//!
//! Everything here waits for the scanner, so call it off the main thread.

#![cfg_attr(not(windows), allow(dead_code))]

/// A scanned picture: `parts` bytes a pixel (1 gray, 3 red-green-blue), top row first.
pub struct Picture {
    pub w: u32,
    pub h: u32,
    pub parts: u8,
    pub data: Vec<u8>,
}

/// What the glass can do. Sizes in 300ths of an inch.
#[derive(Clone, Debug, PartialEq)]
pub struct Glass {
    pub dpis: Vec<u32>,
    pub color: bool,
    pub gray: bool,
    pub max_w: u32,
    pub max_h: u32,
}

/// What to scan. The box is in 300ths of an inch: left, top, width, height.
#[derive(Clone, Copy, Debug)]
pub struct Ask {
    pub dpi: u32,
    pub color: bool,
    pub area: (u32, u32, u32, u32),
}

/// The resolutions worth offering.
const USUAL: [u32; 8] = [75, 100, 150, 200, 300, 400, 600, 1200];

/// Is it the same machine? Goes by the model number: "EPSON ET-2400 Series"
/// on the network and "EPSON ET-2400" in Windows are one scanner.
pub fn same_model(a: &str, b: &str) -> bool {
    let words = |s: &str| -> Vec<String> {
        s.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | '_' | '/'))
            .map(|w| w.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_lowercase())
            .filter(|w| !w.is_empty())
            .collect()
    };
    let model = |w: &String| w.len() >= 3 && w.chars().any(|c| c.is_ascii_digit());
    let (a, b) = (words(a), words(b));
    a == b || a.iter().filter(|w| model(w)).any(|w| b.contains(w))
}

/// Reads the bitmap that a driver hands over. Drivers are careless with the
/// header: the height or the start of the picture may be missing.
fn read_bmp(d: &[u8]) -> Option<Picture> {
    let at = if d.starts_with(b"BM") { 14 } else { 0 };
    let u16_at = |i: usize| Some(u16::from_le_bytes(d.get(i..i + 2)?.try_into().ok()?));
    let i32_at = |i: usize| Some(i32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?));
    let head = i32_at(at)? as usize;
    if !(40..=200).contains(&head) {
        return None;
    }
    let (w, h, bits) = (i32_at(at + 4)?, i32_at(at + 8)?, u16_at(at + 14)? as usize);
    let (packing, used) = (i32_at(at + 16)?, i32_at(at + 32)? as usize);
    if w <= 0 || w > 100_000 || h.unsigned_abs() > 200_000 || !matches!(bits, 1 | 8 | 24 | 32) || !(packing == 0 || packing == 3 && bits == 32) {
        return None;
    }
    let w = w as usize;
    let colors = if bits > 8 { 0 } else if used == 0 || used > 1 << bits { 1 << bits } else { used };
    let table = at + head;
    let least = table + colors * 4 + if packing == 3 && head == 40 { 12 } else { 0 };
    let told = if at == 14 { i32_at(10)? as usize } else { 0 };
    let start = if told >= least && told < d.len() { told } else { least };
    let row = (w * bits).div_ceil(32) * 4;
    let there = d.len().checked_sub(start)? / row;
    let h_all = if h == 0 { there } else { h.unsigned_abs() as usize };
    if there == 0 || h_all == 0 {
        return None;
    }
    // Cut short: keep what came, without a blank strip.
    let rows = h_all.min(there);
    let color_at = |i: usize| -> [u8; 3] {
        let c = table + i.min(colors.saturating_sub(1)) * 4;
        [d[c + 2], d[c + 1], d[c]]
    };
    let palette: Vec<[u8; 3]> = (0..colors).map(color_at).collect();
    let gray = bits <= 8 && palette.iter().all(|c| c[0] == c[1] && c[1] == c[2]);
    let parts = if gray { 1 } else { 3 };
    let mut data = Vec::with_capacity(w * rows * parts);
    for y in 0..rows {
        // Stored from the bottom up, unless the height is negative.
        let from = if h < 0 { y } else { rows - 1 - y };
        let line = &d[start + from * row..start + (from + 1) * row];
        for x in 0..w {
            match bits {
                24 | 32 => {
                    let p = &line[x * bits / 8..];
                    data.extend_from_slice(&[p[2], p[1], p[0]]);
                }
                _ => {
                    let i = if bits == 8 { line[x] as usize } else { (line[x / 8] >> (7 - x % 8) & 1) as usize };
                    let c = palette[i.min(palette.len() - 1)];
                    data.extend_from_slice(&c[..parts]);
                }
            }
        }
    }
    Some(Picture { w: w as u32, h: rows as u32, parts: parts as u8, data })
}

#[cfg(windows)]
pub use driver::{find, glass, scan};

#[cfg(windows)]
mod driver {
    use super::*;
    use anyhow::{anyhow, bail, Result};
    use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
    use std::sync::Arc;
    use windows::core::{implement, Interface, BSTR, GUID, HRESULT, PROPVARIANT};
    use windows::Win32::Devices::ImageAcquisition::*;
    use windows::Win32::Foundation::{HGLOBAL, S_FALSE};
    use windows::Win32::System::Com::StructuredStorage::*;
    use windows::Win32::System::Com::*;

    const INT: u16 = 3; // VT_I4
    const TEXT: u16 = 8; // VT_BSTR
    const ID: u16 = 72; // VT_CLSID
    const INTS: u16 = 0x1003; // VT_VECTOR | VT_I4
    const SCANNER: i32 = 1; // StiDeviceTypeScanner
    const CAN_SCAN: i32 = 0x2000; // WiaItemTypeTransfer
    const FILE: i32 = 2; // TYMED_FILE

    /// Laid out as PROPVARIANT, with the parts in reach.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Value {
        kind: u16,
        pad: [u16; 3],
        a: usize,
        b: usize,
    }

    impl Value {
        fn new(kind: u16, a: usize) -> Value {
            Value { kind, pad: [0; 3], a, b: 0 }
        }

        fn int(&self) -> Option<i32> {
            matches!(self.kind, INT | 19 | 22 | 23).then_some(self.a as i32)
        }

        /// The numbers in it, if it's a list of them.
        unsafe fn ints(&self) -> Vec<i32> {
            let (n, p) = (self.a as u32 as usize, self.b as *const i32);
            if self.kind != INTS || p.is_null() || n > 4096 {
                return vec![];
            }
            std::slice::from_raw_parts(p, n).to_vec()
        }
    }

    const _: () = assert!(size_of::<Value>() == size_of::<PROPVARIANT>());

    fn spec(id: u32) -> PROPSPEC {
        PROPSPEC { ulKind: PRSPEC_PROPID, Anonymous: PROPSPEC_0 { propid: id } }
    }

    unsafe fn read(p: &IWiaPropertyStorage, id: u32) -> Option<i32> {
        let mut v = Value::new(0, 0);
        p.ReadMultiple(1, &spec(id), (&mut v as *mut Value).cast()).ok()?;
        let n = v.int();
        let _ = PropVariantClear((&mut v as *mut Value).cast());
        n
    }

    unsafe fn read_text(p: &IWiaPropertyStorage, id: u32) -> Option<String> {
        let mut v = Value::new(0, 0);
        p.ReadMultiple(1, &spec(id), (&mut v as *mut Value).cast()).ok()?;
        let s = (v.kind == TEXT && v.a != 0).then(|| {
            // Borrowed: PropVariantClear frees it.
            let b = std::mem::ManuallyDrop::new(BSTR::from_raw(v.a as *const u16));
            String::from_utf16_lossy(b.as_wide())
        });
        let _ = PropVariantClear((&mut v as *mut Value).cast());
        s
    }

    unsafe fn write(p: &IWiaPropertyStorage, id: u32, n: i32) -> windows::core::Result<()> {
        let v = Value::new(INT, n as u32 as usize);
        p.WriteMultiple(1, &spec(id), (&v as *const Value).cast(), WIA_IPA_FIRST)
    }

    unsafe fn write_id(p: &IWiaPropertyStorage, id: u32, g: &GUID) -> windows::core::Result<()> {
        let v = Value::new(ID, g as *const GUID as usize);
        p.WriteMultiple(1, &spec(id), (&v as *const Value).cast(), WIA_IPA_FIRST)
    }

    /// What a setting may be.
    enum Allowed {
        Any,
        Range(i32, i32, i32),
        List(Vec<i32>),
    }

    unsafe fn allowed(p: &IWiaPropertyStorage, id: u32) -> Allowed {
        let (mut flags, mut v) = (0u32, Value::new(0, 0));
        if p.GetPropertyAttributes(1, &spec(id), &mut flags, (&mut v as *mut Value).cast()).is_err() {
            return Allowed::Any;
        }
        let n = v.ints();
        let _ = PropVariantClear((&mut v as *mut Value).cast());
        if flags & WIA_PROP_RANGE != 0 && n.len() >= 4 {
            Allowed::Range(n[0], n[2], n[3])
        } else if flags & WIA_PROP_LIST != 0 && n.len() > 2 {
            Allowed::List(n[2..].to_vec())
        } else {
            Allowed::Any
        }
    }

    /// Sets a position or a size as near to `n` as the scanner takes.
    unsafe fn write_near(p: &IWiaPropertyStorage, id: u32, n: i32) {
        let n = match allowed(p, id) {
            Allowed::Range(lo, hi, step) if hi >= lo => {
                let n = n.clamp(lo, hi);
                if step > 1 { lo + (n - lo) / step * step } else { n }
            }
            _ => n,
        };
        let _ = write(p, id, n);
    }

    /// Runs `f` on a thread of its own, set up for Windows' components.
    fn apart<T: Send>(f: impl FnOnce() -> Result<T> + Send) -> Result<T> {
        std::thread::scope(|s| {
            s.spawn(|| {
                let up = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
                let r = f();
                if up.is_ok() {
                    unsafe { CoUninitialize() };
                }
                r
            })
            .join()
            .unwrap_or_else(|_| Err(anyhow!("The scanner's Windows driver failed.")))
        })
    }

    fn manager() -> windows::core::Result<IWiaDevMgr2> {
        unsafe { CoCreateInstance(&WiaDevMgr2, None, CLSCTX_LOCAL_SERVER) }
    }

    /// What went wrong, in plain words where there are some.
    fn plain(e: windows::core::Error) -> anyhow::Error {
        code(e.code())
    }

    fn code(c: HRESULT) -> anyhow::Error {
        anyhow!(match c {
            WIA_ERROR_OFFLINE | WIA_ERROR_DEVICE_COMMUNICATION | WIA_S_NO_DEVICE_AVAILABLE => "The scanner didn't answer. Is it on?".to_string(),
            WIA_ERROR_BUSY | WIA_ERROR_DEVICE_LOCKED => "The scanner is busy. If another program is using it, close that and try again.".into(),
            WIA_ERROR_WARMING_UP => "The scanner is still warming up. Try again in a moment.".into(),
            WIA_ERROR_COVER_OPEN => "The scanner says its cover is open.".into(),
            WIA_ERROR_USER_INTERVENTION => "The scanner needs attention. Look for a light or a message on it.".into(),
            // The WIA service, switched off or missing.
            HRESULT(-2147023838 | -2147221164 | -2147023143) => "Windows' own scanning service isn't running.".into(),
            c => format!("The scanner's Windows driver reported a problem (0x{:08X}).", c.0 as u32),
        })
    }

    /// The scanners that Windows has a driver for: name and id.
    pub fn find() -> Result<Vec<(String, String)>> {
        apart(|| unsafe {
            let all = manager().and_then(|m| m.EnumDeviceInfo(WIA_DEVINFO_ENUM_LOCAL as i32)).map_err(plain)?;
            let mut out = vec![];
            loop {
                let (mut one, mut n) = (None, 0);
                if all.Next(1, &mut one, &mut n).is_err() {
                    break;
                }
                let Some(p) = one.filter(|_| n == 1) else { break };
                // Cameras come this way too.
                if read(&p, WIA_DIP_DEV_TYPE).is_none_or(|t| t >> 16 & 0xffff != SCANNER) {
                    continue;
                }
                if let Some(id) = read_text(&p, WIA_DIP_DEV_ID).filter(|i| !i.is_empty()) {
                    out.push((read_text(&p, WIA_DIP_DEV_NAME).filter(|n| !n.trim().is_empty()).unwrap_or("Scanner".into()), id));
                }
            }
            Ok(out)
        })
    }

    /// The scanner itself, and its glass.
    unsafe fn open(id: &str) -> Result<(IWiaItem2, IWiaItem2)> {
        let root = manager().and_then(|m| m.CreateDevice(0, &BSTR::from(id))).map_err(plain)?;
        let parts = root.EnumChildItems(None).map_err(plain)?;
        let mut other = None;
        loop {
            let (mut one, mut n) = (None, 0);
            if parts.Next(1, &mut one, &mut n).is_err() {
                break;
            }
            let Some(item) = one.filter(|_: &IWiaItem2| n == 1) else { break };
            match item.GetItemCategory() {
                Ok(c) if c == WIA_CATEGORY_FLATBED => return Ok((root, item)),
                Ok(c) if [WIA_CATEGORY_FEEDER, WIA_CATEGORY_FEEDER_FRONT, WIA_CATEGORY_FEEDER_BACK, WIA_CATEGORY_FILM, WIA_CATEGORY_AUTO, WIA_CATEGORY_FINISHED_FILE].contains(&c) => {}
                // Old drivers may not say what it is.
                _ if other.is_none() && item.GetItemType().is_ok_and(|t| t & CAN_SCAN != 0) => other = Some(item),
                _ => {}
            }
        }
        other.map(|o| (root, o)).ok_or_else(|| anyhow!("That scanner has no flatbed glass, which is what this scans from."))
    }

    pub fn glass(id: &str) -> Result<Glass> {
        apart(|| unsafe {
            let (root, item) = open(id)?;
            let (r, p) = (root.cast::<IWiaPropertyStorage>().map_err(plain)?, item.cast::<IWiaPropertyStorage>().map_err(plain)?);
            let mut dpis: Vec<u32> = match allowed(&p, WIA_IPS_XRES) {
                Allowed::List(l) => l.iter().filter(|d| (50..=1200).contains(*d)).map(|d| *d as u32).collect(),
                Allowed::Range(lo, hi, step) => {
                    let step = step.max(1);
                    USUAL.iter().copied().filter(|d| (lo..=hi).contains(&(*d as i32)) && (*d as i32 - lo) % step == 0).collect()
                }
                Allowed::Any => vec![],
            };
            dpis.sort();
            dpis.dedup();
            if dpis.is_empty() {
                dpis.push(300);
            }
            let kinds = match allowed(&p, WIA_IPA_DATATYPE) {
                Allowed::List(l) => l,
                _ => vec![WIA_DATA_COLOR as i32, WIA_DATA_GRAYSCALE as i32],
            };
            // In thousandths of an inch.
            let side = |own: u32, bed: u32, or: u32| {
                read(&p, own).filter(|n| *n > 1000).or_else(|| read(&r, bed).filter(|n| *n > 1000)).map(|n| n as u32 * 3 / 10).unwrap_or(or)
            };
            Ok(Glass {
                dpis,
                color: kinds.contains(&(WIA_DATA_COLOR as i32)),
                gray: kinds.contains(&(WIA_DATA_GRAYSCALE as i32)),
                max_w: side(WIA_IPS_MAX_HORIZONTAL_SIZE, WIA_DPS_HORIZONTAL_BED_SIZE, 2550),
                max_h: side(WIA_IPS_MAX_VERTICAL_SIZE, WIA_DPS_VERTICAL_BED_SIZE, 3508),
            })
        })
    }

    /// Takes the picture from the driver as it comes.
    #[implement(IWiaTransferCallback)]
    struct Taker {
        into: IStream,
        stop: Arc<AtomicBool>,
        /// What the scanner complained of on the way.
        bad: Arc<AtomicI32>,
    }

    impl IWiaTransferCallback_Impl for Taker_Impl {
        fn TransferCallback(&self, _: i32, p: *const WiaTransferParams) -> windows::core::Result<()> {
            if let Some(p) = unsafe { p.as_ref() } {
                if p.lMessage == WIA_TRANSFER_MSG_DEVICE_STATUS as i32 && p.hrErrorStatus.is_err() && p.hrErrorStatus != WIA_ERROR_WARMING_UP {
                    self.bad.store(p.hrErrorStatus.0, Ordering::Relaxed);
                    return Err(p.hrErrorStatus.into());
                }
            }
            // S_FALSE is how to say "stop".
            if self.stop.load(Ordering::Relaxed) { Err(S_FALSE.into()) } else { Ok(()) }
        }

        fn GetNextStream(&self, _: i32, _: &BSTR, _: &BSTR) -> windows::core::Result<IStream> {
            Ok(self.into.clone())
        }
    }

    /// Scans what's on the glass. Also says at what resolution it really was.
    /// `None` if `stop` was set on the way.
    pub fn scan(id: &str, ask: &Ask, stop: &Arc<AtomicBool>) -> Result<Option<(Picture, u32)>> {
        apart(|| unsafe {
            let (_root, item) = open(id)?;
            let p = item.cast::<IWiaPropertyStorage>().map_err(plain)?;
            // Not every driver has every setting, so only the result counts.
            let (intent, kind, depth) = if ask.color {
                (WIA_INTENT_IMAGE_TYPE_COLOR, WIA_DATA_COLOR, 24)
            } else {
                (WIA_INTENT_IMAGE_TYPE_GRAYSCALE, WIA_DATA_GRAYSCALE, 8)
            };
            let _ = write(&p, WIA_IPS_CUR_INTENT, (intent | WIA_INTENT_MAXIMIZE_QUALITY) as i32);
            let _ = write(&p, WIA_IPA_DATATYPE, kind as i32);
            let _ = write(&p, WIA_IPA_DEPTH, depth);
            let _ = write(&p, WIA_IPS_PREVIEW, 0);
            write(&p, WIA_IPS_XRES, ask.dpi as i32).map_err(plain)?;
            let _ = write(&p, WIA_IPS_YRES, ask.dpi as i32);
            let dpi = read(&p, WIA_IPS_XRES).filter(|d| *d > 0).unwrap_or(ask.dpi as i32) as u32;
            let px = |n: u32| (n as u64 * dpi as u64 / 300) as i32;
            let (x, y, w, h) = ask.area;
            // The size limits the place and the other way round, so the size goes both first and last.
            for (size, place, n, from) in [(WIA_IPS_XEXTENT, WIA_IPS_XPOS, w, x), (WIA_IPS_YEXTENT, WIA_IPS_YPOS, h, y)] {
                write_near(&p, size, px(n));
                write_near(&p, place, px(from));
                write_near(&p, size, px(n));
            }
            write_id(&p, WIA_IPA_FORMAT, &WiaImgFmt_BMP).map_err(plain)?;
            let _ = write(&p, WIA_IPA_TYMED, FILE);

            let into = CreateStreamOnHGlobal(HGLOBAL::default(), true).map_err(plain)?;
            let bad = Arc::new(AtomicI32::new(0));
            let taker: IWiaTransferCallback = Taker { into: into.clone(), stop: stop.clone(), bad: bad.clone() }.into();
            let done = item.cast::<IWiaTransfer>().and_then(|t| t.Download(0, &taker));
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            if let Err(e) = done {
                let b = bad.load(Ordering::Relaxed);
                return Err(if b != 0 { code(HRESULT(b)) } else { plain(e) });
            }
            let d = contents(&into)?;
            match read_bmp(&d) {
                Some(pic) => Ok(Some((pic, dpi))),
                None => bail!("The scanner's Windows driver sent something that isn't a picture."),
            }
        })
    }

    unsafe fn contents(s: &IStream) -> Result<Vec<u8>> {
        s.Seek(0, STREAM_SEEK_SET, None).map_err(plain)?;
        let (mut out, mut buf) = (vec![], vec![0u8; 1 << 20]);
        loop {
            let mut n = 0u32;
            s.Read(buf.as_mut_ptr().cast(), buf.len() as u32, Some(&mut n)).ok().map_err(plain)?;
            if n == 0 {
                return Ok(out);
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_machine_two_names() {
        assert!(same_model("EPSON ET-2400 Series", "EPSON ET-2400 Series (Network)"));
        assert!(same_model("Brother HL-L3290CDW series", "Brother HL-L3290CDW [b42200123456]"));
        assert!(!same_model("EPSON ET-2400 Series", "EPSON Perfection V300"));
        assert!(!same_model("Epson Scanner", "Brother Scanner"));
        assert!(same_model("Scanner", "scanner"));
    }

    fn bmp(w: i32, h: i32, bits: u16, table: &[u8], start: u32, rows: &[u8]) -> Vec<u8> {
        let mut d = b"BM".to_vec();
        for n in [0u32, 0, start, 40, w as u32, h as u32] {
            d.extend(n.to_le_bytes());
        }
        d.extend(1u16.to_le_bytes());
        d.extend(bits.to_le_bytes());
        for n in [0u32, 0, 0, 0, table.len() as u32 / 4, 0] {
            d.extend(n.to_le_bytes());
        }
        d.extend(table);
        d.extend(rows);
        d
    }

    #[test]
    fn bitmaps() {
        // Two rows of one pixel, bottom row first: blue below, red above.
        let rows = [255, 0, 0, 0, 0, 0, 255, 0];
        for (h, start) in [(2, 54), (0, 54), (2, 0)] {
            let p = read_bmp(&bmp(1, h, 24, &[], start, &rows)).unwrap();
            assert_eq!((p.w, p.h, p.parts, p.data.as_slice()), (1, 2, 3, &[255, 0, 0, 0, 0, 255][..]));
        }
        assert_eq!(read_bmp(&bmp(1, -2, 24, &[], 54, &rows)).unwrap().data, [0, 0, 255, 255, 0, 0]);
        // Without the file header.
        assert_eq!(read_bmp(&bmp(1, 2, 24, &[], 54, &rows)[14..]).unwrap().h, 2);
        // Cut short.
        assert_eq!(read_bmp(&bmp(1, 9, 24, &[], 54, &rows)).unwrap().h, 2);
        // Gray, by its table.
        let table: Vec<u8> = (0..=255u8).flat_map(|n| [n, n, n, 0]).collect();
        let p = read_bmp(&bmp(3, 1, 8, &table, 54 + 1024, &[7, 8, 9, 0])).unwrap();
        assert_eq!((p.parts, p.data), (1, vec![7, 8, 9]));
        // Black and white.
        let p = read_bmp(&bmp(3, 1, 1, &[0, 0, 0, 0, 255, 255, 255, 0], 62, &[0b1010_0000, 0, 0, 0])).unwrap();
        assert_eq!(p.data, [255, 0, 255]);
        assert!(read_bmp(b"BM").is_none() && read_bmp(b"").is_none() && read_bmp(&[0xff; 80]).is_none());
    }
}
