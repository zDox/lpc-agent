//! Minimal MPEG-TS parsing: split a byte stream into 188-byte packets, find PAT/PMT, the video PID,
//! PES starts with their PTS, and keyframes (random access indicator or an IDR NAL in the first
//! packet of the PES). Platform independent, no allocation per packet.

pub const TS_PACKET: usize = 188;
const SYNC: u8 = 0x47;

/// 33-bit PTS/DTS wrap, in 90 kHz ticks.
pub const PTS_WRAP: u64 = 1 << 33;

/// Re-aligns an arbitrary byte stream to 188-byte packets (drops garbage until sync is found).
#[derive(Default)]
pub struct TsSplitter {
    buf: Vec<u8>,
    /// Bytes dropped while looking for sync (diagnostics).
    pub dropped: u64,
}

impl TsSplitter {
    /// Feed bytes; `f` is called for every complete, sync-confirmed packet.
    pub fn feed(&mut self, data: &[u8], mut f: impl FnMut(&[u8])) {
        self.buf.extend_from_slice(data);
        let mut pos = 0;
        // A packet is accepted once the next sync byte is also visible (needs 189 bytes), which
        // keeps one packet of latency but makes false syncs on payload bytes practically impossible.
        while self.buf.len() - pos > TS_PACKET {
            if self.buf[pos] == SYNC && self.buf[pos + TS_PACKET] == SYNC {
                f(&self.buf[pos..pos + TS_PACKET]);
                pos += TS_PACKET;
            } else {
                pos += 1;
                self.dropped += 1;
            }
        }
        self.buf.drain(..pos);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketKind {
    Pat,
    Pmt,
    /// A packet of the video PID. `pes_start` packets carry the PES header (and thus the PTS).
    Video {
        pes_start: bool,
        pts: Option<u64>,
        keyframe: bool,
    },
    Other,
}

#[derive(Default)]
pub struct TsAnalyzer {
    pmt_pid: Option<u16>,
    video_pid: Option<u16>,
    codec: Option<Codec>,
}

struct Header<'a> {
    pid: u16,
    pusi: bool,
    rai: bool,
    payload: &'a [u8],
}

fn header(pkt: &[u8]) -> Option<Header<'_>> {
    if pkt.len() != TS_PACKET || pkt[0] != SYNC || pkt[1] & 0x80 != 0 {
        return None;
    }
    let pid = (u16::from(pkt[1] & 0x1f) << 8) | u16::from(pkt[2]);
    let pusi = pkt[1] & 0x40 != 0;
    let afc = (pkt[3] >> 4) & 3;
    let mut off = 4;
    let mut rai = false;
    if afc & 2 != 0 {
        let af_len = usize::from(pkt[4]);
        rai = af_len > 0 && pkt[5] & 0x40 != 0;
        off = 5 + af_len;
    }
    let payload = if afc & 1 != 0 && off < TS_PACKET {
        &pkt[off..]
    } else {
        &[][..]
    };
    Some(Header {
        pid,
        pusi,
        rai,
        payload,
    })
}

/// Section bytes after the pointer field, if the packet starts a section.
fn section(payload: &[u8]) -> Option<&[u8]> {
    let ptr = usize::from(*payload.first()?);
    payload.get(1 + ptr..)
}

fn parse_pts(b: &[u8]) -> Option<u64> {
    if b.len() < 5 {
        return None;
    }
    Some(
        (u64::from((b[0] >> 1) & 7) << 30)
            | (u64::from(b[1]) << 22)
            | (u64::from(b[2] >> 1) << 15)
            | (u64::from(b[3]) << 7)
            | u64::from(b[4] >> 1),
    )
}

/// True if the Annex-B byte stream contains an IDR (H.264 NAL 5) or IRAP (HEVC 16..=21) NAL.
fn has_idr(data: &[u8], codec: Codec) -> bool {
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            let b = data[i + 3];
            let hit = match codec {
                Codec::H264 => b & 0x1f == 5,
                Codec::Hevc => (16..=21).contains(&((b >> 1) & 0x3f)),
            };
            if hit {
                return true;
            }
            i += 3;
        } else {
            i += 1;
        }
    }
    false
}

impl TsAnalyzer {
    #[allow(dead_code)]
    pub fn video_pid(&self) -> Option<u16> {
        self.video_pid
    }

    #[allow(dead_code)]
    pub fn codec(&self) -> Option<Codec> {
        self.codec
    }

    pub fn analyze(&mut self, pkt: &[u8]) -> PacketKind {
        let Some(h) = header(pkt) else {
            return PacketKind::Other;
        };
        if h.pid == 0 {
            if h.pusi {
                self.parse_pat(h.payload);
            }
            return PacketKind::Pat;
        }
        if Some(h.pid) == self.pmt_pid {
            if h.pusi {
                self.parse_pmt(h.payload);
            }
            return PacketKind::Pmt;
        }
        if Some(h.pid) != self.video_pid {
            return PacketKind::Other;
        }
        if !h.pusi {
            return PacketKind::Video {
                pes_start: false,
                pts: None,
                keyframe: false,
            };
        }
        let p = h.payload;
        let mut pts = None;
        let mut body: &[u8] = &[];
        if p.len() >= 9 && p[0] == 0 && p[1] == 0 && p[2] == 1 {
            let hdr_len = usize::from(p[8]);
            if p[7] & 0x80 != 0 {
                pts = parse_pts(&p[9..]);
            }
            body = p.get(9 + hdr_len..).unwrap_or(&[]);
        }
        let idr = self.codec.is_some_and(|c| has_idr(body, c));
        PacketKind::Video {
            pes_start: true,
            pts,
            keyframe: h.rai || idr,
        }
    }

    fn parse_pat(&mut self, payload: &[u8]) {
        let Some(s) = section(payload) else { return };
        if s.len() < 8 || s[0] != 0 {
            return;
        }
        let len = ((usize::from(s[1]) & 0xf) << 8) | usize::from(s[2]);
        let end = (3 + len).saturating_sub(4).min(s.len());
        let mut i = 8;
        while i + 4 <= end {
            let program = (u16::from(s[i]) << 8) | u16::from(s[i + 1]);
            let pid = (u16::from(s[i + 2] & 0x1f) << 8) | u16::from(s[i + 3]);
            if program != 0 {
                if self.pmt_pid != Some(pid) {
                    self.pmt_pid = Some(pid);
                    self.video_pid = None;
                }
                return;
            }
            i += 4;
        }
    }

    fn parse_pmt(&mut self, payload: &[u8]) {
        let Some(s) = section(payload) else { return };
        if s.len() < 12 || s[0] != 2 {
            return;
        }
        let len = ((usize::from(s[1]) & 0xf) << 8) | usize::from(s[2]);
        let end = (3 + len).saturating_sub(4).min(s.len());
        let mut i = 12 + (((usize::from(s[10]) & 0xf) << 8) | usize::from(s[11]));
        while i + 5 <= end {
            let st = s[i];
            let pid = (u16::from(s[i + 1] & 0x1f) << 8) | u16::from(s[i + 2]);
            let es_len = ((usize::from(s[i + 3]) & 0xf) << 8) | usize::from(s[i + 4]);
            let codec = match st {
                0x1b => Some(Codec::H264),
                0x24 => Some(Codec::Hevc),
                _ => None,
            };
            if let Some(c) = codec {
                self.video_pid = Some(pid);
                self.codec = Some(c);
                return;
            }
            i += 5 + es_len;
        }
    }
}

/// Test helpers that build TS packets; also used by the ring buffer tests.
#[cfg(test)]
pub mod testgen {
    use super::*;

    pub const PMT_PID: u16 = 0x1000;
    pub const VIDEO_PID: u16 = 0x100;

    fn pkt(pid: u16, pusi: bool, rai: bool, cc: u8, payload: &[u8]) -> Vec<u8> {
        let mut p = vec![0xff; TS_PACKET];
        p[0] = SYNC;
        p[1] = (u8::from(pusi) << 6) | (pid >> 8) as u8;
        p[2] = pid as u8;
        let room = TS_PACKET - 4;
        let (afc, mut off) = if rai || payload.len() < room {
            (3, 4)
        } else {
            (1, 4)
        };
        p[3] = (afc << 4) | (cc & 0xf);
        if afc == 3 {
            // adaptation field with stuffing so the payload sits at the end
            let af_total = room - payload.len();
            let af_len = af_total - 1;
            p[4] = af_len as u8;
            if af_len > 0 {
                p[5] = if rai { 0x40 } else { 0 };
            }
            off = 4 + af_total;
        }
        p[off..off + payload.len()].copy_from_slice(payload);
        p
    }

    pub fn pat() -> Vec<u8> {
        let mut s = vec![
            0u8,
            0xb0,
            13,
            0,
            1,
            0xc1,
            0,
            0,
            0,
            1,
            0xe0 | (PMT_PID >> 8) as u8,
            PMT_PID as u8,
        ];
        s.extend_from_slice(&[0, 0, 0, 0]);
        let mut pl = vec![0u8];
        pl.extend(s);
        pkt(0, true, false, 0, &pl)
    }

    pub fn pmt(stream_type: u8) -> Vec<u8> {
        let mut s = vec![
            2u8,
            0xb0,
            18,
            0,
            1,
            0xc1,
            0,
            0,
            0xe0 | (VIDEO_PID >> 8) as u8,
            VIDEO_PID as u8,
            0xf0,
            0,
        ];
        s.extend_from_slice(&[
            stream_type,
            0xe0 | (VIDEO_PID >> 8) as u8,
            VIDEO_PID as u8,
            0xf0,
            0,
        ]);
        s.extend_from_slice(&[0, 0, 0, 0]);
        let mut pl = vec![0u8];
        pl.extend(s);
        pkt(PMT_PID, true, false, 0, &pl)
    }

    fn pts_bytes(pts: u64) -> [u8; 5] {
        [
            0x21 | (((pts >> 30) & 7) as u8) << 1,
            (pts >> 22) as u8,
            (((pts >> 15) & 0x7f) as u8) << 1 | 1,
            (pts >> 7) as u8,
            ((pts & 0x7f) as u8) << 1 | 1,
        ]
    }

    /// First packet of a video PES. `key`: set RAI (and optionally put an IDR NAL in the payload).
    pub fn video_start(pts: u64, rai: bool, idr_nal: Option<u8>) -> Vec<u8> {
        let mut pl = vec![0, 0, 1, 0xe0, 0, 0, 0x80, 0x80, 5];
        pl.extend_from_slice(&pts_bytes(pts));
        if let Some(n) = idr_nal {
            pl.extend_from_slice(&[0, 0, 0, 1, 0x09, 0xf0, 0, 0, 1, n, 0x88]);
        } else {
            pl.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x9a]);
        }
        pkt(VIDEO_PID, true, rai, 0, &pl)
    }

    pub fn video_cont(fill: u8) -> Vec<u8> {
        pkt(VIDEO_PID, false, false, 1, &[fill; 184])
    }

    pub fn other(pid: u16) -> Vec<u8> {
        pkt(pid, false, false, 0, &[1, 2, 3])
    }
}

#[cfg(test)]
mod tests {
    use super::testgen::*;
    use super::*;

    fn warm(a: &mut TsAnalyzer) {
        assert_eq!(a.analyze(&pat()), PacketKind::Pat);
        assert_eq!(a.analyze(&pmt(0x1b)), PacketKind::Pmt);
    }

    #[test]
    fn finds_video_pid_and_codec() {
        let mut a = TsAnalyzer::default();
        warm(&mut a);
        assert_eq!(a.video_pid(), Some(VIDEO_PID));
        assert_eq!(a.codec(), Some(Codec::H264));
    }

    #[test]
    fn hevc_codec() {
        let mut a = TsAnalyzer::default();
        a.analyze(&pat());
        a.analyze(&pmt(0x24));
        assert_eq!(a.codec(), Some(Codec::Hevc));
    }

    #[test]
    fn keyframe_by_rai_and_by_idr_nal() {
        let mut a = TsAnalyzer::default();
        warm(&mut a);
        let k = a.analyze(&video_start(900_000, true, None));
        assert_eq!(
            k,
            PacketKind::Video {
                pes_start: true,
                pts: Some(900_000),
                keyframe: true
            }
        );
        let k = a.analyze(&video_start(903_000, false, Some(0x65)));
        assert_eq!(
            k,
            PacketKind::Video {
                pes_start: true,
                pts: Some(903_000),
                keyframe: true
            }
        );
        let p = a.analyze(&video_start(906_000, false, None));
        assert_eq!(
            p,
            PacketKind::Video {
                pes_start: true,
                pts: Some(906_000),
                keyframe: false
            }
        );
        // non-IDR slice NAL (type 1) is no keyframe
        let p = a.analyze(&video_start(909_000, false, Some(0x41)));
        assert!(matches!(
            p,
            PacketKind::Video {
                keyframe: false,
                ..
            }
        ));
    }

    #[test]
    fn continuation_and_other_pids() {
        let mut a = TsAnalyzer::default();
        warm(&mut a);
        assert_eq!(
            a.analyze(&video_cont(7)),
            PacketKind::Video {
                pes_start: false,
                pts: None,
                keyframe: false
            }
        );
        assert_eq!(a.analyze(&other(0x101)), PacketKind::Other);
        assert_eq!(a.analyze(&[0u8; 10]), PacketKind::Other);
    }

    #[test]
    fn pts_33_bit_roundtrip() {
        let mut a = TsAnalyzer::default();
        warm(&mut a);
        let big = PTS_WRAP - 5;
        let k = a.analyze(&video_start(big, true, None));
        assert!(matches!(k, PacketKind::Video { pts: Some(p), .. } if p == big));
    }

    #[test]
    fn splitter_resyncs_and_handles_odd_chunks() {
        let mut stream = vec![1u8, 2, 3]; // garbage
        for i in 0..5u8 {
            stream.extend(video_cont(i));
        }
        let mut sp = TsSplitter::default();
        let mut n = 0;
        for chunk in stream.chunks(100) {
            sp.feed(chunk, |p| {
                assert_eq!(p.len(), TS_PACKET);
                n += 1;
            });
        }
        // the last packet is held back until the next sync byte is visible
        assert_eq!(n, 4);
        assert_eq!(sp.dropped, 3);
        sp.feed(&video_cont(9), |_| n += 1);
        assert_eq!(n, 5);
    }
}
