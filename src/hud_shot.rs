//! A screenshot of the HUD over USB (`docs/hud-protocol.md`, "Screenshot (USB only)"; AH-347): the
//! request record, the device's chunked reply, its `rle1` compression, the assembly of a reply with
//! its time limits, and the PNG. Pure but for [`save_png`], so both ends are tested without a port.
use crate::hud_link::frame;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::{
    path::Path,
    time::{Duration, Instant},
};

/// The largest width or height a device may send.
pub const MAX_SIDE: u32 = 800;
/// Compressed bytes in every chunk but the last (3072 base64 characters).
pub const CHUNK_BYTES: usize = 2304;
/// The most chunks one reply may have.
pub const MAX_CHUNKS: u32 = 64;
/// How long the first chunk may take after the request.
pub const FIRST_WAIT: Duration = Duration::from_secs(3);
/// How long the next chunk may take after the last one.
pub const GAP: Duration = Duration::from_secs(2);
/// How long a whole reply may take.
pub const TOTAL: Duration = Duration::from_secs(30);
/// The least time between the starts of two screenshots.
pub const MIN_INTERVAL: Duration = Duration::from_secs(2);
/// How often the command line asks the resident whether the screenshot is there.
pub const POLL: Duration = Duration::from_millis(150);

/// The greys a PNG gets for the levels 0 (black) to 3 (white).
const GREYS: [u8; 4] = [0, 85, 170, 255];

/// A frame as Seeed's `Canvas` stores it: rows of `(width + 3) / 4` bytes, four pixels a byte, the
/// leftmost in the top two bits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

impl Frame {
    /// The bytes of one row.
    pub fn stride(width: u32) -> usize {
        width.div_ceil(4) as usize
    }

    /// A frame of `data`, or `None` when a side is out of range or `data` is not exactly the frame.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Option<Self> {
        let sides = 1..=MAX_SIDE;
        (sides.contains(&width)
            && sides.contains(&height)
            && data.len() == Self::stride(width) * height as usize)
            .then_some(Self {
                width,
                height,
                data,
            })
    }

    /// A frame of one grey level (0–3) a pixel, row by row; padding bits are white.
    pub fn from_levels(width: u32, height: u32, levels: &[u8]) -> Option<Self> {
        if levels.len() != width as usize * height as usize || levels.iter().any(|l| *l > 3) {
            return None;
        }
        let stride = Self::stride(width);
        let mut data = vec![0xff; stride * height as usize];
        for (i, level) in levels.iter().enumerate() {
            let (x, y) = (i % width as usize, i / width as usize);
            let shift = (3 - x % 4) * 2;
            let byte = &mut data[y * stride + x / 4];
            *byte = (*byte & !(3 << shift)) | (level << shift);
        }
        Self::new(width, height, data)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    /// The raw bytes, as sent.
    pub fn data(&self) -> &[u8] {
        &self.data
    }

    /// The grey level (0 black … 3 white) of each pixel, row by row.
    pub fn levels(&self) -> Vec<u8> {
        let stride = Self::stride(self.width);
        let mut out = Vec::with_capacity(self.width as usize * self.height as usize);
        for row in self.data.chunks_exact(stride) {
            for x in 0..self.width as usize {
                out.push((row[x / 4] >> ((3 - x % 4) * 2)) & 3);
            }
        }
        out
    }

    /// The frame as a greyscale PNG.
    pub fn png(&self) -> Result<Vec<u8>, String> {
        let greys = self
            .levels()
            .into_iter()
            .map(|l| GREYS[l as usize])
            .collect();
        let image = image::GrayImage::from_raw(self.width, self.height, greys)
            .ok_or("cannot make the image")?;
        let mut out = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|_| "cannot encode the PNG")?;
        Ok(out.into_inner())
    }
}

/// Writes the frame to `path` as a PNG, never leaving half a file.
pub fn save_png(frame: &Frame, path: &Path) -> Result<(), String> {
    let png = frame.png()?;
    crate::atomic_file::write(path, &png, false)
        .map_err(|error| format!("cannot write {}: {error}", path.display()))
}

/// `rle1` as the reference encoder writes it: 3 to 129 equal bytes are a run packet, the rest
/// literals of at most 128 bytes.
pub fn rle_encode(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(raw.len() / 8 + 16);
    let mut literal_start = None::<usize>;
    let flush = |out: &mut Vec<u8>, from: &mut Option<usize>, to: usize| {
        if let Some(start) = from.take() {
            out.push((to - start - 1) as u8);
            out.extend_from_slice(&raw[start..to]);
        }
    };
    let mut i = 0;
    while i < raw.len() {
        let run = raw[i..]
            .iter()
            .take(129)
            .take_while(|b| **b == raw[i])
            .count();
        if run >= 3 {
            flush(&mut out, &mut literal_start, i);
            out.push(0x80 + (run - 2) as u8);
            out.push(raw[i]);
            i += run;
        } else {
            let start = *literal_start.get_or_insert(i);
            i += 1;
            if i - start == 128 {
                flush(&mut out, &mut literal_start, i);
            }
        }
    }
    flush(&mut out, &mut literal_start, i);
    out
}

/// Decompresses `rle1` into exactly `size` bytes; `None` for a short, long or torn stream.
pub fn rle_decode(encoded: &[u8], size: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(size);
    let mut rest = encoded;
    while let Some((&header, tail)) = rest.split_first() {
        if header < 0x80 {
            let count = header as usize + 1;
            let literal = tail.get(..count)?;
            if out.len() + count > size {
                return None;
            }
            out.extend_from_slice(literal);
            rest = &tail[count..];
        } else {
            let count = (header - 0x80) as usize + 2;
            let (&byte, tail) = tail.split_first()?;
            if out.len() + count > size {
                return None;
            }
            out.resize(out.len() + count, byte);
            rest = tail;
        }
    }
    (out.len() == size).then_some(out)
}

/// The host's request frame.
pub fn request_frame(id: u32) -> String {
    frame(&format!("{{\"shot\":{id}}}"))
}

/// The device's reply frames for `frame`, as the reference encoder writes them.
pub fn reply_frames(id: u32, frame_data: &Frame) -> Vec<String> {
    let encoded = rle_encode(&frame_data.data);
    let crc = crate::hud_link::crc32(&frame_data.data);
    let chunks: Vec<&[u8]> = encoded.chunks(CHUNK_BYTES).collect();
    let count = chunks.len();
    chunks
        .iter()
        .enumerate()
        .map(|(i, chunk)| {
            frame(&format!(
                "{{\"shot\":{{\"id\":{id},\"w\":{},\"h\":{},\"enc\":\"rle1\",\"crc\":\"{crc:08x}\",\"i\":{i},\"n\":{count},\"d\":\"{}\"}}}}",
                frame_data.width,
                frame_data.height,
                STANDARD.encode(chunk)
            ))
        })
        .collect()
}

/// Why a screenshot could not be taken, or a page not shown (AH-348).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    /// `[hud]` is off, or switched off in the tray menu.
    Off,
    /// `[hud]` has no `serial_port`.
    NoPort,
    /// The port is not open: no device on the cable.
    NoDevice,
    /// The device's hello did not announce the request.
    TooOld,
    /// Another request of the same kind is in progress, here or on the device.
    Busy,
    /// The last one started less than [`MIN_INTERVAL`] ago.
    TooSoon,
    /// The device has drawn nothing yet.
    NoFrame,
    /// The device refused for a reason this aHerald does not know.
    Refused,
    /// The device did not answer in time.
    Timeout,
    /// The reply was damaged and dropped.
    Damaged,
    /// The device went away, or the screenshot asked for is not known.
    Lost,
}

impl Failure {
    /// What the command line says.
    pub fn message(self) -> &'static str {
        match self {
            Self::Off => {
                "the HUD is off: set [hud] enabled = true, or switch HUD on in the tray menu"
            }
            Self::NoPort => "no HUD serial port: set [hud] serial_port",
            Self::NoDevice => "no HUD device on the serial port (is it plugged in?)",
            Self::TooOld => "the HUD firmware is too old for this request (update it)",
            Self::Busy => "the HUD is busy with another request of this kind; try again",
            Self::TooSoon => "a HUD screenshot was just taken; try again in two seconds",
            Self::NoFrame => "the HUD has not drawn anything yet",
            Self::Refused => "the HUD refused the screenshot",
            Self::Timeout => "the HUD did not answer in time (is its firmware too old?)",
            Self::Damaged => "the HUD's screen arrived damaged; try again",
            Self::Lost => "the HUD request was lost (the device went away?)",
        }
    }
}

/// One chunk of a reply.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chunk {
    pub id: u32,
    pub width: u32,
    pub height: u32,
    pub crc: u32,
    pub index: u32,
    pub count: u32,
    pub data: Vec<u8>,
}

/// What a device sent about a screenshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Chunk(Chunk),
    Refused {
        id: u32,
        failure: Failure,
    },
    /// A record for `id` that breaks the protocol: the reply is dropped.
    Damaged {
        id: u32,
    },
}

impl Reply {
    fn id(&self) -> u32 {
        match self {
            Self::Chunk(chunk) => chunk.id,
            Self::Refused { id, .. } | Self::Damaged { id } => *id,
        }
    }
}

/// The reply in a device's `shot` record, or `None` without a valid `id`.
pub fn parse_reply(shot: &serde_json::Value) -> Option<Reply> {
    let object = shot.as_object()?;
    let id = u32::try_from(object.get("id")?.as_u64()?)
        .ok()
        .filter(|id| *id > 0)?;
    if let Some(error) = object.get("error") {
        let failure = match error.as_str() {
            Some("no_frame") => Failure::NoFrame,
            Some("busy") => Failure::Busy,
            _ => Failure::Refused,
        };
        return Some(Reply::Refused { id, failure });
    }
    Some(parse_chunk(object, id).map_or(Reply::Damaged { id }, Reply::Chunk))
}

fn parse_chunk(object: &serde_json::Map<String, serde_json::Value>, id: u32) -> Option<Chunk> {
    let number = |name: &str| u32::try_from(object.get(name)?.as_u64()?).ok();
    let sides = 1..=MAX_SIDE;
    let (width, height) = (number("w")?, number("h")?);
    let (index, count) = (number("i")?, number("n")?);
    if !sides.contains(&width)
        || !sides.contains(&height)
        || !(1..=MAX_CHUNKS).contains(&count)
        || index >= count
        || object.get("enc")?.as_str()? != "rle1"
    {
        return None;
    }
    let crc = object.get("crc")?.as_str()?;
    if crc.len() != 8 || !crc.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let crc = u32::from_str_radix(crc, 16).ok()?;
    let text = object.get("d")?.as_str()?;
    if text.len() > CHUNK_BYTES.div_ceil(3) * 4 {
        return None;
    }
    let data = STANDARD.decode(text).ok()?;
    let full = index + 1 < count;
    if data.is_empty() || data.len() > CHUNK_BYTES || (full && data.len() != CHUNK_BYTES) {
        return None;
    }
    Some(Chunk {
        id,
        width,
        height,
        crc,
        index,
        count,
        data,
    })
}

/// Where a screenshot stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Pending,
    Done(Frame),
    Failed(Failure),
}

/// One reply being put together, with its time limits.
#[derive(Clone, Debug)]
pub struct Capture {
    id: u32,
    started: Instant,
    last: Option<Instant>,
    /// `(width, height, crc, count)` of the first chunk.
    header: Option<(u32, u32, u32, u32)>,
    /// The index of the chunk that comes next.
    next: u32,
    encoded: Vec<u8>,
}

impl Capture {
    /// A request for `id` sent at `now`.
    pub fn new(id: u32, now: Instant) -> Self {
        Self {
            id,
            started: now,
            last: None,
            header: None,
            next: 0,
            encoded: Vec::new(),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    /// [`Progress::Failed`] with [`Failure::Timeout`] once a time limit passed, else pending.
    pub fn check(&self, now: Instant) -> Progress {
        let late = match self.last {
            None => now.saturating_duration_since(self.started) > FIRST_WAIT,
            Some(last) => now.saturating_duration_since(last) > GAP,
        };
        if late || now.saturating_duration_since(self.started) > TOTAL {
            Progress::Failed(Failure::Timeout)
        } else {
            Progress::Pending
        }
    }

    /// Takes a reply at `now`. A reply to another request is ignored.
    pub fn take(&mut self, reply: Reply, now: Instant) -> Progress {
        if reply.id() != self.id {
            return self.check(now);
        }
        if let Progress::Failed(failure) = self.check(now) {
            return Progress::Failed(failure);
        }
        let chunk = match reply {
            Reply::Chunk(chunk) => chunk,
            Reply::Refused { failure, .. } => return Progress::Failed(failure),
            Reply::Damaged { .. } => return Progress::Failed(Failure::Damaged),
        };
        let header = (chunk.width, chunk.height, chunk.crc, chunk.count);
        if *self.header.get_or_insert(header) != header || chunk.index != self.next {
            return Progress::Failed(Failure::Damaged);
        }
        self.next += 1;
        self.last = Some(now);
        self.encoded.extend_from_slice(&chunk.data);
        if chunk.index + 1 < chunk.count {
            return Progress::Pending;
        }
        let (width, height, crc, _) = header;
        let size = Frame::stride(width) * height as usize;
        let Some(raw) = rle_decode(&self.encoded, size) else {
            return Progress::Failed(Failure::Damaged);
        };
        if crate::hud_link::crc32(&raw) != crc {
            return Progress::Failed(Failure::Damaged);
        }
        Frame::new(width, height, raw).map_or(Progress::Failed(Failure::Damaged), Progress::Done)
    }
}

/// The resident's answer to the command line, over IPC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ShotReply {
    /// The request is on its way; ask again with `id`.
    Started {
        id: u32,
    },
    Pending,
    /// The raw frame in base64.
    Done {
        width: u32,
        height: u32,
        frame: String,
    },
    Failed {
        failure: Failure,
    },
}

impl ShotReply {
    /// The reply for a screenshot's progress.
    pub fn from_progress(progress: Progress) -> Self {
        match progress {
            Progress::Pending => Self::Pending,
            Progress::Failed(failure) => Self::Failed { failure },
            Progress::Done(frame) => Self::Done {
                width: frame.width,
                height: frame.height,
                frame: STANDARD.encode(&frame.data),
            },
        }
    }
}

/// The command line's side: starts a screenshot through `ask` (`None` starts one, `Some(id)` asks
/// about it), asks again every [`POLL`] through `pause` until the frame is there, and returns it or
/// the reason it is not. `ask` fails only when the resident cannot be reached.
pub fn take(
    mut ask: impl FnMut(Option<u32>) -> Result<ShotReply, String>,
    mut pause: impl FnMut(Duration),
) -> Result<Frame, String> {
    let id = match ask(None)? {
        ShotReply::Started { id } => id,
        ShotReply::Failed { failure } => return Err(failure.message().into()),
        _ => return Err("unexpected answer from the resident".into()),
    };
    // The resident gives up after TOTAL; a little more covers the polls themselves.
    let polls = (TOTAL + Duration::from_secs(5)).as_millis() / POLL.as_millis();
    for _ in 0..polls {
        pause(POLL);
        match ask(Some(id))? {
            ShotReply::Pending => {}
            ShotReply::Done {
                width,
                height,
                frame,
            } => {
                let data = STANDARD
                    .decode(frame)
                    .map_err(|_| "the resident sent a damaged frame")?;
                return Frame::new(width, height, data)
                    .ok_or_else(|| "the resident sent a damaged frame".into());
            }
            ShotReply::Failed { failure } => return Err(failure.message().into()),
            ShotReply::Started { .. } => return Err("unexpected answer from the resident".into()),
        }
    }
    Err(Failure::Timeout.message().into())
}
