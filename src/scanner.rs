//! Scanning straight from a network scanner with eSCL (also called AirScan),
//! the open protocol most network scanners speak: a few plain web requests,
//! no driver. Pages arrive as JPEGs. (From DocBox; keep the two alike.)
//!
//! The scan request copies what Apple's Image Capture sends, in the same
//! order. A Brother HL-L3290CDW quietly falls back to a full page at
//! 200 dpi when the request is written differently (Dec 2026).

use anyhow::{anyhow, bail, Result};
use reqwest::{Client, StatusCode, Url};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scanner {
    pub name: String,
    /// Its eSCL address, e.g. http://BRW123.local:80/eSCL, or "wia:" and
    /// Windows' id for one that's used through its Windows driver.
    pub url: String,
}

/// What a scanner's glass can do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Caps {
    pub name: String,
    pub dpis: Vec<u32>,
    pub color: bool,
    pub gray: bool,
    /// Largest area, in 300ths of an inch.
    pub max_w: u32,
    pub max_h: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct Opts {
    pub dpi: u32,
    pub color: bool,
    pub a4: bool,
}

// ---------------------------------------------------------------- finding it

/// "192.168.0.52" or a full address -> the eSCL address.
pub fn address(typed: &str) -> String {
    let t = typed.trim().trim_end_matches('/');
    let t = if t.contains("://") { t.to_string() } else { format!("http://{t}") };
    let has_path = t.split_once("://").is_some_and(|(_, r)| r.contains('/'));
    if has_path { t } else { format!("{t}/eSCL") }
}

/// Look for scanners announcing themselves on the network (Bonjour). Blocking.
#[cfg(not(target_os = "macos"))]
pub fn find() -> Result<Vec<Scanner>> {
    use mdns_sd::{ServiceDaemon, ServiceEvent};
    let mdns = ServiceDaemon::new()?;
    let events = mdns.browse("_uscan._tcp.local.")?;
    let start = Instant::now();
    let mut found: Vec<Scanner> = vec![];
    let mut since: Option<Instant> = None;
    // Once one answers, give any others a moment more.
    while start.elapsed() < Duration::from_secs(5) && since.is_none_or(|s| s.elapsed() < Duration::from_millis(700)) {
        let Ok(ServiceEvent::ServiceResolved(i)) = events.recv_timeout(Duration::from_millis(150)) else { continue };
        let Some(ip) = i.get_addresses_v4().into_iter().next() else { continue };
        let rs = i.get_property_val_str("rs").map(|v| v.trim_matches('/')).filter(|v| !v.is_empty()).unwrap_or("eSCL");
        let s = Scanner { name: i.get_property_val_str("ty").unwrap_or("Scanner").to_string(), url: format!("http://{ip}:{}/{rs}", i.get_port()) };
        if !found.contains(&s) {
            found.push(s);
        }
        since.get_or_insert_with(Instant::now);
    }
    let _ = mdns.shutdown();
    Ok(found)
}

/// Look for scanners announcing themselves on the network (Bonjour). Blocking.
#[cfg(target_os = "macos")]
pub fn find() -> Result<Vec<Scanner>> {
    use anyhow::Context;
    use std::io::Read;
    let mut child = std::process::Command::new("dns-sd")
        .args(["-Z", "_uscan._tcp", "local."])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .context("couldn't look for scanners")?;
    let text = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u8>::new()));
    let (mut pipe, t2) = (child.stdout.take().unwrap(), text.clone());
    std::thread::spawn(move || {
        let mut buf = [0u8; 4096];
        while let Ok(n) = pipe.read(&mut buf) {
            if n == 0 {
                break;
            }
            t2.lock().unwrap().extend_from_slice(&buf[..n]);
        }
    });
    let start = Instant::now();
    let mut found = vec![];
    let mut since = None;
    while start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(150));
        found = parse_zone(&String::from_utf8_lossy(&text.lock().unwrap()));
        // Once one answers, give any others a moment more.
        if !found.is_empty() && since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(700) {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    Ok(found)
}

#[cfg(any(target_os = "macos", test))]
/// Read `dns-sd -Z` output: an SRV line (where) and a TXT line (what) each.
fn parse_zone(text: &str) -> Vec<Scanner> {
    let mut at: Vec<(String, String)> = vec![];
    let mut out: Vec<Scanner> = vec![];
    for line in text.lines() {
        let Some((inst, rest)) = line.split_once(char::is_whitespace) else { continue };
        let w: Vec<&str> = rest.split_whitespace().collect();
        match w.first() {
            Some(&"SRV") if w.len() >= 5 => at.push((inst.to_string(), format!("http://{}:{}", w[4].trim_end_matches('.'), w[3]))),
            Some(&"TXT") => {
                let Some((_, host)) = at.iter().find(|(i, _)| i == inst) else { continue };
                let val = |k: &str| rest.split('"').find_map(|p| p.strip_prefix(k)).unwrap_or("").to_string();
                let (rs, ty) = (val("rs="), val("ty="));
                let rs = if rs.is_empty() { "eSCL" } else { rs.trim_matches('/') };
                let s = Scanner { name: if ty.is_empty() { "Scanner".into() } else { ty }, url: format!("{host}/{rs}") };
                if !out.contains(&s) {
                    out.push(s);
                }
            }
            _ => {}
        }
    }
    out
}

/// All the scanners there are: the one typed in or those on the network, and
/// on Windows also the ones with a Windows driver.
pub async fn all(typed: &str) -> Result<Vec<Scanner>> {
    let typed = typed.trim().to_string();
    let net = if typed.is_empty() {
        tokio::task::spawn_blocking(find).await.map_err(|_| anyhow!("Couldn't look for scanners.")).and_then(|r| r)
    } else {
        Ok(vec![Scanner { name: typed.clone(), url: address(&typed) }])
    };
    #[cfg(windows)]
    {
        let own = tokio::task::spawn_blocking(crate::wia::find).await.ok().and_then(|r| r.ok()).unwrap_or_default();
        if own.is_empty() {
            return net;
        }
        let mut list = net.unwrap_or_default();
        if !typed.is_empty() {
            // Something at that address that isn't an eSCL scanner shouldn't hide the ones that work.
            match caps(&list[0].url).await {
                Ok(c) => list[0].name = c.name,
                Err(_) => list.clear(),
            }
        }
        // One that does both is used over the network, without the driver in between.
        for (name, id) in own {
            if !list.iter().any(|s| !s.url.starts_with(WIA) && crate::wia::same_model(&s.name, &name)) {
                list.push(Scanner { name, url: format!("{WIA}{id}") });
            }
        }
        Ok(list)
    }
    #[cfg(not(windows))]
    net
}

/// Marks a scanner that's used through its Windows driver.
#[cfg(windows)]
const WIA: &str = "wia:";

#[cfg(windows)]
async fn wia_caps(id: String) -> Result<Caps> {
    let ask = tokio::task::spawn_blocking(move || crate::wia::glass(&id));
    let Ok(r) = tokio::time::timeout(Duration::from_secs(60), ask).await else { bail!("The scanner didn't answer. Is it on?") };
    let g = r.map_err(|_| anyhow!("The scanner's Windows driver failed."))??;
    Ok(Caps { name: String::new(), dpis: g.dpis, color: g.color, gray: g.gray, max_w: g.max_w, max_h: g.max_h })
}

#[cfg(windows)]
async fn wia_page(id: String, c: &Caps, o: &Opts) -> Result<Vec<u8>> {
    use image25::codecs::jpeg::{JpegEncoder, PixelDensity};
    use std::sync::atomic::{AtomicBool, Ordering};
    let (w, h) = if o.a4 { (2480, 3508) } else { (2550, 3300) };
    let ask = crate::wia::Ask {
        dpi: nearest(c, o.dpi),
        color: (o.color && c.color) || !c.gray,
        area: (0, 0, w.min(c.max_w), h.min(c.max_h)),
    };
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let work = tokio::task::spawn_blocking(move || {
        let Some((p, dpi)) = crate::wia::scan(&id, &ask, &s2)? else { bail!("The scan was stopped.") };
        let mut out = vec![];
        let mut e = JpegEncoder::new_with_quality(&mut out, 95);
        e.set_pixel_density(PixelDensity::dpi(dpi.min(u16::MAX as u32) as u16));
        let kind = if p.parts == 1 { image25::ExtendedColorType::L8 } else { image25::ExtendedColorType::Rgb8 };
        e.encode(&p.data, p.w, p.h, kind)?;
        Ok(out)
    });
    match tokio::time::timeout(Duration::from_secs(180), work).await {
        Ok(r) => r.map_err(|_| anyhow!("The scanner's Windows driver failed."))?,
        Err(_) => {
            stop.store(true, Ordering::Relaxed);
            bail!("The scanner stopped without sending the page.")
        }
    }
}

// ---------------------------------------------------------------- talking to it

fn client(url: &str) -> Result<Client> {
    let mut b = Client::builder().connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(120)).no_proxy();
    if url.starts_with("https:") {
        // Printers sign their own certificates, so there's nothing to check them against.
        b = b.danger_accept_invalid_certs(true);
    }
    Ok(b.build()?)
}

fn unreachable(e: reqwest::Error) -> anyhow::Error {
    if e.is_connect() || e.is_timeout() {
        let mac = " If your Mac asked whether Recipe Box may use the local network, it needs to be allowed (System Settings > Privacy & Security > Local Network).";
        anyhow!("The scanner didn't answer. Is it on?{}", if cfg!(target_os = "macos") { mac } else { "" })
    } else {
        anyhow!("Trouble talking to the scanner: {e}")
    }
}

/// The text inside every <x:name>...</x:name>, whatever the prefix.
fn tags<'a>(xml: &'a str, name: &str) -> Vec<&'a str> {
    let mut out = vec![];
    let mut rest = xml;
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        let Some(end) = rest.find('>') else { break };
        let full = rest[..end].split_whitespace().next().unwrap_or("");
        if full.starts_with('/') || full.rsplit(':').next() != Some(name) || rest[..end].ends_with('/') {
            continue;
        }
        let body = &rest[end + 1..];
        if let Some(close) = body.find(&format!("</{full}>")) {
            out.push(body[..close].trim());
        }
    }
    out
}

fn parse_caps(xml: &str) -> Result<Caps> {
    let glass = *tags(xml, "Platen").first().ok_or_else(|| anyhow!("That scanner has no flatbed glass, which is what Recipe Box scans from."))?;
    let num = |n: &str, or: u32| tags(glass, n).first().and_then(|v| v.parse().ok()).unwrap_or(or);
    let mut dpis: Vec<u32> = tags(glass, "XResolution").iter().filter_map(|v| v.parse().ok()).collect();
    dpis.sort();
    dpis.dedup();
    if dpis.is_empty() {
        dpis.push(300);
    }
    let modes = tags(glass, "ColorMode");
    Ok(Caps {
        name: tags(xml, "MakeAndModel").first().unwrap_or(&"Scanner").to_string(),
        dpis,
        color: modes.contains(&"RGB24"),
        gray: modes.contains(&"Grayscale8"),
        max_w: num("MaxWidth", 2550),
        max_h: num("MaxHeight", 3300),
    })
}

pub async fn caps(url: &str) -> Result<Caps> {
    #[cfg(windows)]
    if let Some(id) = url.strip_prefix(WIA) {
        return wia_caps(id.to_string()).await;
    }
    let r = client(url)?.get(format!("{url}/ScannerCapabilities")).send().await.map_err(unreachable)?;
    if !r.status().is_success() {
        bail!("There's something at {url}, but it doesn't answer as a scanner (it said {}).", r.status());
    }
    parse_caps(&r.text().await.map_err(unreachable)?)
}

/// The nearest resolution it offers.
fn nearest(c: &Caps, dpi: u32) -> u32 {
    c.dpis.iter().copied().min_by_key(|d| d.abs_diff(dpi)).unwrap_or(300)
}

/// The scan request. Keep the order and the attributes: see the note at the top.
fn settings_xml(c: &Caps, o: &Opts) -> String {
    let (w, h) = if o.a4 { (2480, 3508) } else { (2550, 3300) };
    let (w, h) = (w.min(c.max_w), h.min(c.max_h));
    let color = if (o.color && c.color) || !c.gray { "RGB24" } else { "Grayscale8" };
    let dpi = nearest(c, o.dpi);
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><scan:ScanSettings xmlns:scan=\"http://schemas.hp.com/imaging/escl/2011/05/03\" xmlns:pwg=\"http://www.pwg.org/schemas/2010/12/sm\">\
<pwg:Version>2.0</pwg:Version><scan:Intent>TextAndGraphic</scan:Intent>\
<pwg:ScanRegions pwg:MustHonor=\"true\"><pwg:ScanRegion><pwg:ContentRegionUnits>escl:ThreeHundredthsOfInches</pwg:ContentRegionUnits>\
<pwg:Width>{w}</pwg:Width><pwg:Height>{h}</pwg:Height><pwg:XOffset>0</pwg:XOffset><pwg:YOffset>0</pwg:YOffset></pwg:ScanRegion></pwg:ScanRegions>\
<pwg:DocumentFormat>image/jpeg</pwg:DocumentFormat><pwg:InputSource>Platen</pwg:InputSource><scan:ColorMode>{color}</scan:ColorMode>\
<scan:XResolution>{dpi}</scan:XResolution><scan:YResolution>{dpi}</scan:YResolution></scan:ScanSettings>"
    )
}

/// Scan what's on the glass. Returns a JPEG.
pub async fn scan_page(url: &str, caps: &Caps, o: &Opts) -> Result<Vec<u8>> {
    #[cfg(windows)]
    if let Some(id) = url.strip_prefix(WIA) {
        return wia_page(id.to_string(), caps, o).await;
    }
    let cl = client(url)?;
    let r = cl
        .post(format!("{url}/ScanJobs"))
        .header("Content-Type", "text/xml")
        .body(settings_xml(caps, o))
        .send()
        .await
        .map_err(unreachable)?;
    match r.status() {
        s if s.is_success() => {}
        StatusCode::CONFLICT | StatusCode::SERVICE_UNAVAILABLE => bail!("The scanner is busy. Try again in a moment."),
        s => bail!("The scanner turned the scan down ({s})."),
    }
    // Where the job is: use its path on the address that we know works.
    let loc = r.headers().get("location").and_then(|v| v.to_str().ok()).ok_or_else(|| anyhow!("The scanner didn't say where the scan is."))?;
    let base = Url::parse(url)?;
    let path = base.join(loc)?.path().trim_end_matches('/').to_string();
    let job = base.join(&path)?;
    let next = format!("{job}/NextDocument");
    let start = Instant::now();
    let got = loop {
        let r = cl.get(&next).send().await.map_err(unreachable)?;
        match r.status() {
            s if s.is_success() => break r.bytes().await.map_err(unreachable).map(|b| b.to_vec()),
            StatusCode::SERVICE_UNAVAILABLE if start.elapsed() < Duration::from_secs(120) => tokio::time::sleep(Duration::from_secs(1)).await,
            s => break Err(anyhow!("The scanner stopped without sending the page ({s}).")),
        }
    };
    // Finish the job (asking for a page that isn't there, then deleting it), so the next scan starts clean.
    if got.is_ok() {
        let _ = cl.get(&next).timeout(Duration::from_secs(10)).send().await;
    }
    let _ = cl.delete(job).timeout(Duration::from_secs(10)).send().await;
    got
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        assert_eq!(address(" 192.168.0.52 "), "http://192.168.0.52/eSCL");
        assert_eq!(address("printer.local:8080/"), "http://printer.local:8080/eSCL");
        assert_eq!(address("https://p.local/eSCL/"), "https://p.local/eSCL");
    }

    #[test]
    fn bonjour() {
        let z = "_uscan._tcp   PTR  Brother\\032X._uscan._tcp\n\
Brother\\032X._uscan._tcp    SRV     0 0 80 BRW1.local. ; Replace with unicast FQDN of target host\n\
Brother\\032X._uscan._tcp    TXT     \"txtvers=1\" \"rs=eSCL\" \"ty=Brother X series\" \"note=\"\n";
        assert_eq!(parse_zone(z), vec![Scanner { name: "Brother X series".into(), url: "http://BRW1.local:80/eSCL".into() }]);
        assert!(parse_zone("Browsing for _uscan._tcp.local.\n").is_empty());
    }

    #[test]
    fn capabilities() {
        let x = "<s:ScannerCapabilities><p:MakeAndModel>Brother X</p:MakeAndModel><s:Platen><s:PlatenInputCaps><s:MaxWidth>2550</s:MaxWidth><s:MaxHeight>3507</s:MaxHeight>\
<s:ColorMode>Grayscale8</s:ColorMode><s:ColorMode>RGB24</s:ColorMode><s:XResolution>300</s:XResolution><s:XResolution>100</s:XResolution></s:PlatenInputCaps></s:Platen>\
<s:Adf><s:XResolution>600</s:XResolution></s:Adf></s:ScannerCapabilities>";
        let c = parse_caps(x).unwrap();
        assert_eq!((c.name.as_str(), c.dpis.clone(), c.color, c.gray, c.max_h), ("Brother X", vec![100, 300], true, true, 3507));
        let s = settings_xml(&c, &Opts { dpi: 300, color: false, a4: true });
        assert!(s.contains("<pwg:Width>2480</pwg:Width><pwg:Height>3507</pwg:Height><pwg:XOffset>0") && s.contains("Grayscale8") && s.contains("<scan:XResolution>300<"));
        assert!(parse_caps("<s:ScannerCapabilities></s:ScannerCapabilities>").is_err());
    }
}
