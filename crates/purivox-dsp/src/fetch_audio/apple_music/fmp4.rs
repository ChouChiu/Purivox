//! FairPlay fMP4 sanitizing and per-sample decryption.
//!
//! Box scanning and init patching follow the reference `am-mp4` implementation
//! (AGPL-3.0-or-later, itouakirai/am-hook) and use the pure-Rust `temari`
//! FairPlay SAMPLE-AES engine (MIT) for the actual key schedule.

use std::ops::Range;

use temari::rounds::{Template, decrypt_par};

#[derive(Debug, Clone, Copy)]
struct BoxHeader {
    typ: [u8; 4],
    start: usize,
    /// Payload start (after size/type/largesize).
    body: usize,
    end: usize,
}

fn be_u32(buf: &[u8], pos: usize) -> u32 {
    u32::from_be_bytes([buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]])
}

fn be_u64(buf: &[u8], pos: usize) -> u64 {
    u64::from_be_bytes(buf[pos..pos + 8].try_into().unwrap())
}

fn children(buf: &[u8], range: Range<usize>) -> Vec<BoxHeader> {
    let mut out = Vec::new();
    let mut pos = range.start;
    let end = range.end.min(buf.len());
    while pos + 8 <= end {
        let size = be_u32(buf, pos) as usize;
        let typ: [u8; 4] = buf[pos + 4..pos + 8].try_into().unwrap();
        let (len, header) = match size {
            0 => (end - pos, 8),
            1 => {
                if pos + 16 > end {
                    break;
                }
                (be_u64(buf, pos + 8) as usize, 16)
            }
            n => (n, 8),
        };
        if len < header || pos + len > end {
            break;
        }
        out.push(BoxHeader {
            typ,
            start: pos,
            body: pos + header,
            end: pos + len,
        });
        pos += len;
    }
    out
}

fn find(buf: &[u8], range: Range<usize>, typ: &[u8; 4]) -> Option<BoxHeader> {
    children(buf, range).into_iter().find(|b| &b.typ == typ)
}

type Renames = Vec<(usize, [u8; 4])>;

fn apply_renames(buf: &mut [u8], renames: &Renames) {
    for (start, typ) in renames {
        buf[start + 4..start + 8].copy_from_slice(typ);
    }
}

/// Rewrites an encrypted init segment so the original codec (`alac`, `mp4a`,
/// `ec-3`, ...) is exposed again and `sinf`/`pssh` boxes become `free`.
pub fn patch_init_segment(init: &[u8]) -> Vec<u8> {
    let mut out = init.to_vec();
    patch_init_in_place(&mut out);
    out
}

fn patch_init_in_place(init: &mut [u8]) {
    let mut renames = Renames::new();
    let mut wipes: Vec<Range<usize>> = Vec::new();
    for moov in children(init, 0..init.len())
        .iter()
        .filter(|b| &b.typ == b"moov")
    {
        for b in children(init, moov.body..moov.end) {
            match &b.typ {
                b"pssh" => renames.push((b.start, *b"free")),
                b"trak" => patch_trak(init, &b, &mut renames, &mut wipes),
                _ => {}
            }
        }
    }
    apply_renames(init, &renames);
    for r in wipes {
        init[r].fill(0);
    }
}

fn patch_trak(src: &[u8], trak: &BoxHeader, renames: &mut Renames, wipes: &mut Vec<Range<usize>>) {
    let stsd = find(src, trak.body..trak.end, b"mdia")
        .and_then(|b| find(src, b.body..b.end, b"minf"))
        .and_then(|b| find(src, b.body..b.end, b"stbl"))
        .and_then(|b| find(src, b.body..b.end, b"stsd"));
    let Some(stsd) = stsd else { return };

    for entry in children(src, stsd.body + 8..stsd.end) {
        let fields = match &entry.typ {
            b"enca" => 28,
            b"encv" => 78,
            _ => continue,
        };
        let Some(sinf) = find(src, entry.body + fields..entry.end, b"sinf") else {
            continue;
        };
        let Some(frma) = find(src, sinf.body..sinf.end, b"frma") else {
            continue;
        };
        if frma.body + 4 > frma.end {
            continue;
        }
        let original: [u8; 4] = src[frma.body..frma.body + 4].try_into().unwrap();
        renames.push((entry.start, original));
        renames.push((sinf.start, *b"free"));
        wipes.push(sinf.body..sinf.end);
    }
}

/// Decrypts one media fragment (`moof` + `mdat`): encryption metadata boxes
/// become `free`, and every sample's encrypted prefix is decrypted in place.
pub fn decrypt_fragment(frag: &[u8], tmpl: &Template) -> Result<Vec<u8>, String> {
    let (samples, renames) = scan_fragment(frag)?;
    let mut out = frag.to_vec();
    apply_renames(&mut out, &renames);
    if samples.is_empty() {
        return Ok(out);
    }
    let refs: Vec<&[u8]> = samples.iter().map(|r| &frag[r.clone()]).collect();
    let plain = decrypt_par(tmpl, &refs);
    for (range, data) in samples.iter().zip(plain) {
        if data.len() != range.len() {
            return Err("decrypted sample length mismatch".into());
        }
        out[range.clone()].copy_from_slice(&data);
    }
    Ok(out)
}

fn scan_fragment(frag: &[u8]) -> Result<(Vec<Range<usize>>, Renames), String> {
    let mut samples: Vec<Range<usize>> = Vec::new();
    let mut renames = Renames::new();
    let mut found_moof = false;

    for moof in children(frag, 0..frag.len())
        .iter()
        .filter(|b| &b.typ == b"moof")
    {
        found_moof = true;
        for b in children(frag, moof.body..moof.end) {
            match &b.typ {
                b"pssh" => renames.push((b.start, *b"free")),
                b"traf" => parse_traf(frag, moof, &b, &mut samples, &mut renames)?,
                _ => {}
            }
        }
    }
    if !found_moof {
        return Err("No moof box found in fragment".into());
    }

    samples.retain(|r| !r.is_empty());
    let mut prev_end = 0;
    for r in &samples {
        if r.start < prev_end || r.end > frag.len() {
            return Err(format!(
                "Sample range {r:?} is out of order or past fragment end {}",
                frag.len()
            ));
        }
        prev_end = r.end;
    }
    Ok((samples, renames))
}

/// ALAC decoder configuration read from the init segment's `alac` cookie.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AlacConfig {
    channels: usize,
    bits: u8,
    max_block: u32,
}

impl AlacConfig {
    fn from_cookie(cookie: &[u8]) -> Option<Self> {
        if cookie.len() != 24 || cookie[4] != 0 {
            return None;
        }
        let config = Self {
            max_block: u32::from_be_bytes(cookie[0..4].try_into().ok()?),
            bits: cookie[5],
            channels: cookie[9] as usize,
        };
        ((1..=2).contains(&config.channels)
            && matches!(config.bits, 16 | 20 | 24 | 32)
            && (1..=65535).contains(&config.max_block))
        .then_some(config)
    }

    fn end_bit(self, packet: &[u8]) -> Option<usize> {
        if packet.len() < 3 {
            return None;
        }
        let header = u32::from_be_bytes([0, packet[0], packet[1], packet[2]]);
        if !matches!((header >> 21, self.channels), (0 | 3, 1) | (1, 2))
            || (header >> 5) & 0xfff != 0
            || (header >> 2) & 3 != 0
            || (header >> 1) & 1 != 1
        {
            return None;
        }
        let partial = (header >> 4) & 1 != 0;
        let samples = if partial {
            if packet.len() < 7 {
                return None;
            }
            (u32::from_be_bytes(packet[2..6].try_into().ok()?) << 7) | (packet[6] >> 1) as u32
        } else {
            self.max_block
        };
        if samples == 0 || samples > self.max_block {
            return None;
        }
        let end = 23
            + if partial { 32 } else { 0 }
            + samples as usize * self.channels * self.bits as usize;
        let remaining = packet.len().checked_mul(8)?.checked_sub(end)?;
        (remaining <= 10).then_some(end)
    }

    fn repair_in_place(self, packet: &mut [u8]) -> bool {
        let Some(end) = self.end_bit(packet) else {
            return false;
        };
        if end + 3 > packet.len() * 8
            || (end..end + 3).all(|i| packet[i / 8] & (0x80 >> (i % 8)) != 0)
        {
            return false;
        }
        for i in end..end + 3 {
            packet[i / 8] |= 0x80 >> (i % 8);
        }
        for i in end + 3..packet.len() * 8 {
            packet[i / 8] &= !(0x80 >> (i % 8));
        }
        true
    }
}

/// Reads the ALAC configuration from an init segment (before or after
/// encryption-box patching).
pub fn alac_config_from_init(init: &[u8]) -> Option<AlacConfig> {
    let moov = find(init, 0..init.len(), b"moov")?;
    for trak in children(init, moov.body..moov.end)
        .iter()
        .filter(|b| &b.typ == b"trak")
    {
        let Some(stsd) = find(init, trak.body..trak.end, b"mdia")
            .and_then(|b| find(init, b.body..b.end, b"minf"))
            .and_then(|b| find(init, b.body..b.end, b"stbl"))
            .and_then(|b| find(init, b.body..b.end, b"stsd"))
        else {
            continue;
        };
        for entry in children(init, stsd.body + 8..stsd.end) {
            if entry.body + 28 > entry.end {
                continue;
            }
            if &entry.typ != b"alac" && &entry.typ != b"enca" {
                continue;
            }
            let is_alac = &entry.typ == b"alac"
                || find(init, entry.body + 28..entry.end, b"sinf")
                    .and_then(|sinf| find(init, sinf.body..sinf.end, b"frma"))
                    .is_some_and(|frma| {
                        frma.body + 4 <= frma.end && &init[frma.body..frma.body + 4] == b"alac"
                    });
            if !is_alac {
                continue;
            }
            let cookie = find(init, entry.body + 28..entry.end, b"alac")?;
            if cookie.end - cookie.body != 28 {
                return None;
            }
            return AlacConfig::from_cookie(&init[cookie.body + 4..cookie.end]);
        }
    }
    None
}

/// Repairs decrypted ALAC samples whose end tags were overwritten by the
/// packaged stream, without changing any box or sample length.
pub fn repair_alac_samples(frag: &mut [u8], config: &AlacConfig) -> Result<usize, String> {
    let (samples, _) = scan_fragment(frag)?;
    Ok(samples
        .into_iter()
        .filter(|range| config.repair_in_place(&mut frag[range.clone()]))
        .count())
}

fn parse_traf(
    src: &[u8],
    moof: &BoxHeader,
    traf: &BoxHeader,
    samples: &mut Vec<Range<usize>>,
    renames: &mut Renames,
) -> Result<(), String> {
    let mut default_size: Option<u32> = None;
    let mut next_data = moof.start;

    for b in children(src, traf.body..traf.end) {
        match &b.typ {
            b"tfhd" => {
                let mut r = Reader::full_box(src, &b)?;
                r.u32()?; // track_ID
                if r.flags & 0x01 != 0 {
                    return Err("tfhd base-data-offset is not supported".into());
                }
                if r.flags & 0x02 != 0 {
                    r.u32()?;
                }
                if r.flags & 0x08 != 0 {
                    r.u32()?;
                }
                if r.flags & 0x10 != 0 {
                    default_size = Some(r.u32()?);
                }
            }
            b"trun" => {
                let mut r = Reader::full_box(src, &b)?;
                let count = r.u32()? as usize;
                let mut pos = next_data;
                if r.flags & 0x01 != 0 {
                    let off = r.u32()? as i32 as i64;
                    pos = usize::try_from(moof.start as i64 + off)
                        .map_err(|_| "trun data_offset points before fragment start")?;
                }
                if r.flags & 0x04 != 0 {
                    r.u32()?;
                }
                if count > src.len() {
                    return Err(format!("Implausible trun sample_count {count}"));
                }
                samples.reserve(count);
                for _ in 0..count {
                    if r.flags & 0x100 != 0 {
                        r.u32()?;
                    }
                    let size = if r.flags & 0x200 != 0 {
                        r.u32()?
                    } else {
                        default_size.ok_or("Sample size missing from both trun and tfhd")?
                    } as usize;
                    if r.flags & 0x400 != 0 {
                        r.u32()?;
                    }
                    if r.flags & 0x800 != 0 {
                        r.u32()?;
                    }
                    samples.push(pos..pos + size);
                    pos += size;
                }
                next_data = pos;
            }
            b"senc" | b"saiz" | b"saio" => renames.push((b.start, *b"free")),
            b"sgpd" | b"sbgp"
                if b.body + 8 <= b.end
                    && matches!(&src[b.body + 4..b.body + 8], b"seig" | b"seam") =>
            {
                renames.push((b.start, *b"free"));
            }
            _ => {}
        }
    }
    Ok(())
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
    end: usize,
    flags: u32,
}

impl<'a> Reader<'a> {
    fn full_box(buf: &'a [u8], b: &BoxHeader) -> Result<Self, String> {
        let mut r = Reader {
            buf,
            pos: b.body,
            end: b.end,
            flags: 0,
        };
        r.flags = r.u32()? & 0x00FF_FFFF;
        Ok(r)
    }

    fn u32(&mut self) -> Result<u32, String> {
        if self.pos + 4 > self.end {
            return Err("Truncated box".into());
        }
        let v = be_u32(self.buf, self.pos);
        self.pos += 4;
        Ok(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_box(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(typ);
        v.extend_from_slice(body);
        v
    }

    fn full(flags: u32, rest: &[u8]) -> Vec<u8> {
        let mut v = flags.to_be_bytes().to_vec();
        v.extend_from_slice(rest);
        v
    }

    #[test]
    fn patches_init_and_exposes_original_codec() {
        let frma = mk_box(b"frma", b"alac");
        let sinf = mk_box(b"sinf", &frma);
        let mut enca_body = vec![0u8; 28];
        enca_body.extend_from_slice(&sinf);
        let enca = mk_box(b"enca", &enca_body);
        let mut stsd_body = full(0, &1u32.to_be_bytes());
        stsd_body.extend_from_slice(&enca);
        let stsd = mk_box(b"stsd", &stsd_body);
        let stbl = mk_box(b"stbl", &stsd);
        let minf = mk_box(b"minf", &stbl);
        let mdia = mk_box(b"mdia", &minf);
        let trak = mk_box(b"trak", &mdia);
        let mut buf = mk_box(b"ftyp", b"M4A ");
        buf.extend_from_slice(&mk_box(b"moov", &trak));

        let patched = patch_init_segment(&buf);
        assert_eq!(patched.len(), buf.len());
        assert!(patched.windows(4).any(|w| w == b"alac"));
        assert!(!patched.windows(4).any(|w| w == b"enca"));
        assert!(!patched.windows(4).any(|w| w == b"frma"));
    }

    #[test]
    fn scans_sample_ranges_and_renames_encryption_boxes() {
        let tfhd = mk_box(b"tfhd", &full(0x020010, &[1, 0, 0, 0, 0, 0, 0, 32]));
        let senc = mk_box(b"senc", &full(0, &[0; 4]));
        let trun_rest = [0, 0, 0, 2];
        let moof_len = 8 + 8 + tfhd.len() + senc.len() + 20;
        let mut trun_rest_vec = trun_rest.to_vec();
        trun_rest_vec.extend_from_slice(&((moof_len + 8) as u32).to_be_bytes());
        let trun = mk_box(b"trun", &full(0x01, &trun_rest_vec));
        let traf = mk_box(b"traf", &[tfhd, senc, trun].concat());
        let mut frag = mk_box(b"moof", &traf);
        assert_eq!(frag.len(), moof_len);
        frag.extend_from_slice(&mk_box(b"mdat", &[0xAB; 64]));

        let (samples, renames) = scan_fragment(&frag).unwrap();
        assert_eq!(samples.len(), 2);
        assert_eq!(samples[0], moof_len + 8..moof_len + 8 + 32);
        assert_eq!(samples[1], moof_len + 40..moof_len + 72);
        assert!(renames.iter().any(|(_, typ)| typ == b"free"));

        let tmpl = Template::new(
            vec![0u8; temari::rounds::CTX_SIZE],
            [0u32; temari::rounds::ST_SIZE],
            temari::rounds::R1Entry {
                rdx: 0,
                rcx: 0,
                rax: 0,
                r9: 0,
                rbp: 0,
            },
        );
        let decrypted = decrypt_fragment(&frag, &tmpl).unwrap();
        assert_eq!(decrypted.len(), frag.len());
        assert!(!decrypted.windows(4).any(|w| w == b"senc"));
    }

    #[test]
    fn rejects_fragment_without_moof() {
        let tmpl = Template::new(
            vec![0u8; temari::rounds::CTX_SIZE],
            [0u32; temari::rounds::ST_SIZE],
            temari::rounds::R1Entry {
                rdx: 0,
                rcx: 0,
                rax: 0,
                r9: 0,
                rbp: 0,
            },
        );
        assert!(decrypt_fragment(&[0u8; 32], &tmpl).is_err());
    }

    #[test]
    fn parses_alac_cookie_and_repairs_sample_end_tag() {
        let cookie = [
            0, 0, 0, 1, 0, 16, 40, 10, 14, 2, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xac, 0x44,
        ];
        let mut entry = vec![0u8; 28];
        entry.extend_from_slice(&mk_box(b"sinf", &mk_box(b"frma", b"alac")));
        entry.extend_from_slice(&mk_box(b"alac", &full(0, &cookie)));
        let enca = mk_box(b"enca", &entry);
        let mut stsd_body = full(0, &1u32.to_be_bytes());
        stsd_body.extend_from_slice(&enca);
        let stsd = mk_box(b"stsd", &stsd_body);
        let moov = mk_box(
            b"moov",
            &mk_box(
                b"trak",
                &mk_box(b"mdia", &mk_box(b"minf", &mk_box(b"stbl", &stsd))),
            ),
        );
        let mut init = mk_box(b"ftyp", b"M4A ");
        init.extend_from_slice(&moov);
        let config = alac_config_from_init(&init).unwrap();
        assert_eq!(config.channels, 2);
        assert_eq!(config.bits, 16);
        assert_eq!(config.max_block, 1);

        let broken = [0x20, 0, 2, 0x12, 0x34, 0x56, 0x78, 0];
        let mut packet = broken;
        assert!(config.repair_in_place(&mut packet));
        assert_eq!(&packet[..6], &broken[..6]);
        assert_eq!(packet[6] & 0xfe, broken[6] & 0xfe);
        assert_eq!(&packet[6..], &[0x79, 0xc0]);
        assert!(!config.repair_in_place(&mut packet));
    }
}
