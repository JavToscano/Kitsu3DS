//! `y2r:u`, the YUV to RGB converter that video playback feeds its decoded frames through.
//!
//! Command numbers, parameter layouts, the input/output formats and the four standard coefficient
//! sets follow 3dbrew's "Camera Services" / "Y2R" pages. The hardware converts while the
//! application streams lines in and out; here the whole picture is converted when
//! `StartConversion` is called, from the buffers the `SetSending*` calls named, into the one
//! `SetReceiving` named, and the transfer-end event is signalled at once. The fixed-point
//! rounding, the layout inside an 8x8 block and dithering (ignored) are **not verified against
//! hardware**.

use kitsune_errors::Result;
use kitsune_kernel::{
    HleService, IpcRequest, IpcResponse, Object, ResetType, ResultCode, ServiceContext,
};

mod cmd {
    pub const SET_INPUT_FORMAT: u16 = 0x0001;
    pub const GET_INPUT_FORMAT: u16 = 0x0002;
    pub const SET_OUTPUT_FORMAT: u16 = 0x0003;
    pub const GET_OUTPUT_FORMAT: u16 = 0x0004;
    pub const SET_ROTATION: u16 = 0x0005;
    pub const GET_ROTATION: u16 = 0x0006;
    pub const SET_BLOCK_ALIGNMENT: u16 = 0x0007;
    pub const GET_BLOCK_ALIGNMENT: u16 = 0x0008;
    pub const SET_SPACIAL_DITHERING: u16 = 0x0009;
    pub const GET_SPACIAL_DITHERING: u16 = 0x000A;
    pub const SET_TEMPORAL_DITHERING: u16 = 0x000B;
    pub const GET_TEMPORAL_DITHERING: u16 = 0x000C;
    pub const SET_TRANSFER_END_INTERRUPT: u16 = 0x000D;
    pub const GET_TRANSFER_END_INTERRUPT: u16 = 0x000E;
    pub const GET_TRANSFER_END_EVENT: u16 = 0x000F;
    pub const SET_SENDING_Y: u16 = 0x0010;
    pub const SET_SENDING_U: u16 = 0x0011;
    pub const SET_SENDING_V: u16 = 0x0012;
    pub const SET_SENDING_YUYV: u16 = 0x0013;
    pub const IS_FINISHED_SENDING_YUV: u16 = 0x0014;
    pub const IS_FINISHED_SENDING_Y: u16 = 0x0015;
    pub const IS_FINISHED_SENDING_U: u16 = 0x0016;
    pub const IS_FINISHED_SENDING_V: u16 = 0x0017;
    pub const SET_RECEIVING: u16 = 0x0018;
    pub const IS_FINISHED_RECEIVING: u16 = 0x0019;
    pub const SET_INPUT_LINE_WIDTH: u16 = 0x001A;
    pub const GET_INPUT_LINE_WIDTH: u16 = 0x001B;
    pub const SET_INPUT_LINES: u16 = 0x001C;
    pub const GET_INPUT_LINES: u16 = 0x001D;
    pub const SET_COEFFICIENT_PARAMS: u16 = 0x001E;
    pub const GET_COEFFICIENT_PARAMS: u16 = 0x001F;
    pub const SET_STANDARD_COEFFICIENT: u16 = 0x0020;
    pub const GET_STANDARD_COEFFICIENT_PARAMS: u16 = 0x0021;
    pub const SET_ALPHA: u16 = 0x0022;
    pub const GET_ALPHA: u16 = 0x0023;
    pub const SET_DITHERING_WEIGHT_PARAMS: u16 = 0x0024;
    pub const GET_DITHERING_WEIGHT_PARAMS: u16 = 0x0025;
    pub const START_CONVERSION: u16 = 0x0026;
    pub const STOP_CONVERSION: u16 = 0x0027;
    pub const IS_BUSY_CONVERSION: u16 = 0x0028;
    pub const SET_PACKAGE_PARAMETER: u16 = 0x0029;
    pub const PING_PROCESS: u16 = 0x002A;
    pub const DRIVER_INITIALIZE: u16 = 0x002B;
    pub const DRIVER_FINALIZE: u16 = 0x002C;
    pub const GET_PACKAGE_PARAMETER: u16 = 0x002D;
}

/// The standard coefficient sets (ITU-R BT.601, BT.709, and both with range scaling), each
/// `[rgb_y, r_v, g_v, g_u, b_u, r_offset, g_offset, b_offset]` as 16-bit words.
pub const STANDARD_COEFFICIENTS: [[u16; 8]; 4] = [
    [0x100, 0x166, 0xB6, 0x58, 0x1C5, 0xE991, 0x10EE, 0xE3A5],
    [0x100, 0x193, 0x77, 0x2F, 0x1DB, 0xE6CD, 0x0A7C, 0xE2AF],
    [0x12A, 0x198, 0xD0, 0x64, 0x204, 0xE422, 0x10F2, 0xDD65],
    [0x12A, 0x1CA, 0x88, 0x36, 0x21C, 0xE0FC, 0x099C, 0xDBDF],
];

/// Where one input plane or the output is in the caller's memory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Transfer {
    address: u32,
    /// Total bytes of data.
    size: u32,
    /// Data comes in runs of `unit` bytes, each followed by `gap` bytes that are skipped.
    unit: u32,
    gap: u32,
}

/// The converter.
#[derive(Debug, Default)]
pub struct Y2r {
    input_format: u8,
    output_format: u8,
    rotation: u8,
    block_alignment: u8,
    spacial_dithering: u8,
    temporal_dithering: u8,
    transfer_end_interrupt: u8,
    width: u16,
    lines: u16,
    coefficients: [u16; 8],
    alpha: u16,
    dithering_weights: Vec<u32>,
    /// Y, U, V (or the packed YUYV stream in slot 0) and the output.
    sending: [Transfer; 3],
    receiving: Transfer,
    event: Option<u32>,
}

impl Y2r {
    /// Service name.
    pub const NAME: &'static str = "y2r:u";

    /// Creates the service.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads `t.size` bytes that sit in runs of `t.unit` separated by `t.gap`.
    fn gather(ctx: &ServiceContext<'_>, t: Transfer) -> Result<Vec<u8>> {
        let mut out = Vec::with_capacity(t.size as usize);
        let (mut at, mut left) = (t.address, t.size);
        if t.unit == 0 || t.gap == 0 {
            return ctx.mem.read_bytes(at, left as usize);
        }
        while left > 0 {
            let n = left.min(t.unit);
            out.extend(ctx.mem.read_bytes(at, n as usize)?);
            at = at.wrapping_add(n + t.gap);
            left -= n;
        }
        Ok(out)
    }

    /// Writes `data` in runs of `t.unit` bytes separated by `t.gap`, at most `t.size` bytes.
    fn scatter(ctx: &mut ServiceContext<'_>, t: Transfer, data: &[u8]) -> Result<()> {
        let data = &data[..data.len().min(t.size as usize)];
        if t.unit == 0 || t.gap == 0 {
            return ctx.mem.write_bytes(t.address, data);
        }
        let mut at = t.address;
        for run in data.chunks(t.unit as usize) {
            ctx.mem.write_bytes(at, run)?;
            at = at.wrapping_add(run.len() as u32 + t.gap);
        }
        Ok(())
    }

    /// Converts the picture described by the current parameters.
    fn convert(&self, ctx: &mut ServiceContext<'_>) -> Result<()> {
        let (w, h) = (usize::from(self.width), usize::from(self.lines));
        if w == 0 || h == 0 || self.receiving.size == 0 {
            return Ok(());
        }
        // Bring every input to one byte per sample and find how the chroma planes are laid out.
        let wide = matches!(self.input_format, 2 | 3);
        let narrow = |v: Vec<u8>| -> Vec<u8> {
            if wide {
                v.as_chunks::<2>().0.iter().map(|s| s[0]).collect()
            } else {
                v
            }
        };
        let rgb = if self.input_format == 4 {
            // Packed Y0 U Y1 V.
            let data = Self::gather(ctx, self.sending[0])?;
            let sample = |x: usize, y: usize| {
                let pair = data.get((y * w + (x & !1)) * 2..).unwrap_or(&[]);
                let get = |i: usize| pair.get(i).copied().unwrap_or(0);
                (get((x & 1) * 2), get(1), get(3))
            };
            self.to_rgb(w, h, sample)
        } else {
            let y_plane = narrow(Self::gather(ctx, self.sending[0])?);
            let u_plane = narrow(Self::gather(ctx, self.sending[1])?);
            let v_plane = narrow(Self::gather(ctx, self.sending[2])?);
            // 4:2:0 halves the chroma vertically as well.
            let halve = usize::from(matches!(self.input_format, 1 | 3));
            let cw = w.div_ceil(2);
            let sample = |x: usize, y: usize| {
                let c = (y >> halve) * cw + x / 2;
                (
                    y_plane.get(y * w + x).copied().unwrap_or(0),
                    u_plane.get(c).copied().unwrap_or(0x80),
                    v_plane.get(c).copied().unwrap_or(0x80),
                )
            };
            self.to_rgb(w, h, sample)
        };
        // Rotate clockwise in quarter turns.
        let (ow, oh) = if self.rotation & 1 == 1 {
            (h, w)
        } else {
            (w, h)
        };
        let source = |x: usize, y: usize| -> [u8; 3] {
            let (sx, sy) = match self.rotation & 3 {
                0 => (x, y),
                1 => (y, h - 1 - x),
                2 => (w - 1 - x, h - 1 - y),
                _ => (w - 1 - y, x),
            };
            rgb[sy * w + sx]
        };
        let bpp = match self.output_format {
            0 => 4,
            1 => 3,
            _ => 2,
        };
        let mut out = Vec::with_capacity(ow * oh * bpp);
        let mut put = |[r, g, b]: [u8; 3]| match self.output_format {
            0 => out.extend([self.alpha as u8, b, g, r]),
            1 => out.extend([b, g, r]),
            2 => {
                let a = u16::from(self.alpha & 0x80 != 0);
                let v = (u16::from(r >> 3) << 11)
                    | (u16::from(g >> 3) << 6)
                    | (u16::from(b >> 3) << 1)
                    | a;
                out.extend(v.to_le_bytes());
            }
            _ => {
                let v = (u16::from(r >> 3) << 11) | (u16::from(g >> 2) << 5) | u16::from(b >> 3);
                out.extend(v.to_le_bytes());
            }
        };
        if self.block_alignment == 1 {
            // 8x8 blocks, left to right and top to bottom, each in the Z order textures use.
            for by in (0..oh).step_by(8) {
                for bx in (0..ow).step_by(8) {
                    for i in 0..64usize {
                        let (mut x, mut y) = (0, 0);
                        for bit in 0..3 {
                            x |= ((i >> (2 * bit)) & 1) << bit;
                            y |= ((i >> (2 * bit + 1)) & 1) << bit;
                        }
                        let (x, y) = ((bx + x).min(ow - 1), (by + y).min(oh - 1));
                        put(source(x, y));
                    }
                }
            }
        } else {
            for y in 0..oh {
                for x in 0..ow {
                    put(source(x, y));
                }
            }
        }
        Self::scatter(ctx, self.receiving, &out)
    }

    /// Applies the coefficients to every pixel; `sample` returns a pixel's (Y, U, V).
    fn to_rgb(
        &self,
        w: usize,
        h: usize,
        sample: impl Fn(usize, usize) -> (u8, u8, u8),
    ) -> Vec<[u8; 3]> {
        let c = self.coefficients.map(|v| i32::from(v as i16));
        let mut rgb = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let (luma, u, v) = sample(x, y);
                let (luma, u, v) = (i32::from(luma), i32::from(u), i32::from(v));
                // The offsets carry three fraction bits fewer than the products. Half a unit is
                // added before the last shift so that full white comes out as 255.
                let scaled = c[0] * luma;
                let finish =
                    |v: i32, offset: i32| (((v >> 3) + offset + 0x10) >> 5).clamp(0, 255) as u8;
                rgb.push([
                    finish(scaled + c[1] * v, c[5]),
                    finish(scaled - c[2] * v - c[3] * u, c[6]),
                    finish(scaled + c[4] * u, c[7]),
                ]);
            }
        }
        rgb
    }

    /// Applies the packed parameters of `SetPackageParameter` (twelve bytes).
    fn set_package(&mut self, b: &[u8]) {
        self.input_format = b[0];
        self.output_format = b[1];
        self.rotation = b[2];
        self.block_alignment = b[3];
        self.width = u16::from_le_bytes([b[4], b[5]]);
        self.lines = u16::from_le_bytes([b[6], b[7]]);
        if let Some(set) = STANDARD_COEFFICIENTS.get(usize::from(b[8])) {
            self.coefficients = *set;
        }
        self.alpha = u16::from_le_bytes([b[10], b[11]]);
    }
}

/// Packs eight 16-bit words into four 32-bit ones (low half first).
fn pack(words: [u16; 8]) -> [u32; 4] {
    std::array::from_fn(|i| u32::from(words[2 * i]) | (u32::from(words[2 * i + 1]) << 16))
}

impl HleService for Y2r {
    fn name(&self) -> &str {
        Self::NAME
    }

    fn save_state(
        &mut self,
        w: &mut kitsune_memory::state::Writer,
        _mem: &mut kitsune_memory::AddressSpace,
    ) -> Result<()> {
        w.put(&[
            self.input_format,
            self.output_format,
            self.rotation,
            self.block_alignment,
            self.spacial_dithering,
            self.temporal_dithering,
            self.transfer_end_interrupt,
        ]);
        w.put(&(self.width, self.lines, self.alpha));
        w.put(&self.coefficients);
        w.put(&self.dithering_weights);
        let [y, u, v] = self.sending;
        for t in [y, u, v, self.receiving] {
            w.put(&[t.address, t.size, t.unit, t.gap]);
        }
        w.put(&self.event);
        Ok(())
    }

    fn load_state(&mut self, r: &mut kitsune_memory::state::Reader<'_>) -> Result<()> {
        // A snapshot from before the converter kept any state has nothing for it.
        if r.is_empty() {
            *self = Self::default();
            return Ok(());
        }
        let bytes: [u8; 7] = r.get()?;
        [
            self.input_format,
            self.output_format,
            self.rotation,
            self.block_alignment,
            self.spacial_dithering,
            self.temporal_dithering,
            self.transfer_end_interrupt,
        ] = bytes;
        (self.width, self.lines, self.alpha) = r.get()?;
        self.coefficients = r.get()?;
        self.dithering_weights = r.get()?;
        let mut transfers = [Transfer::default(); 4];
        for t in &mut transfers {
            let [address, size, unit, gap]: [u32; 4] = r.get()?;
            *t = Transfer {
                address,
                size,
                unit,
                gap,
            };
        }
        self.sending = [transfers[0], transfers[1], transfers[2]];
        self.receiving = transfers[3];
        self.event = r.get()?;
        Ok(())
    }

    fn dispatch(
        &mut self,
        request: &IpcRequest,
        ctx: &mut ServiceContext<'_>,
    ) -> Result<IpcResponse> {
        let ok = ResultCode::SUCCESS.0;
        let id = request.command_id;
        let n = &request.normal;
        let done = || Some(IpcResponse::result(id, ResultCode::SUCCESS));
        let value = |v: u32| Some(IpcResponse::new(id, &[ok, v], &[]));
        // SetSending* / SetReceiving(address, size, transfer unit, transfer gap, process handle).
        // For a 400-pixel picture inside a 512-wide buffer the unit is one line (or one row of
        // blocks) and the gap skips the rest of the buffer's width.
        let transfer = || Transfer {
            address: n[0],
            size: n[1],
            // Both are 16-bit parameters; the upper half of their words is not defined.
            unit: n[2] & 0xFFFF,
            gap: n[3] & 0xFFFF,
        };
        let reply = match id {
            cmd::SET_INPUT_FORMAT if n.len() == 1 => {
                self.input_format = n[0] as u8;
                done()
            }
            cmd::GET_INPUT_FORMAT if n.is_empty() => value(self.input_format.into()),
            cmd::SET_OUTPUT_FORMAT if n.len() == 1 => {
                self.output_format = n[0] as u8;
                done()
            }
            cmd::GET_OUTPUT_FORMAT if n.is_empty() => value(self.output_format.into()),
            cmd::SET_ROTATION if n.len() == 1 => {
                self.rotation = n[0] as u8;
                done()
            }
            cmd::GET_ROTATION if n.is_empty() => value(self.rotation.into()),
            cmd::SET_BLOCK_ALIGNMENT if n.len() == 1 => {
                self.block_alignment = n[0] as u8;
                done()
            }
            cmd::GET_BLOCK_ALIGNMENT if n.is_empty() => value(self.block_alignment.into()),
            cmd::SET_SPACIAL_DITHERING if n.len() == 1 => {
                self.spacial_dithering = n[0] as u8;
                done()
            }
            cmd::GET_SPACIAL_DITHERING if n.is_empty() => value(self.spacial_dithering.into()),
            cmd::SET_TEMPORAL_DITHERING if n.len() == 1 => {
                self.temporal_dithering = n[0] as u8;
                done()
            }
            cmd::GET_TEMPORAL_DITHERING if n.is_empty() => value(self.temporal_dithering.into()),
            cmd::SET_TRANSFER_END_INTERRUPT if n.len() == 1 => {
                self.transfer_end_interrupt = n[0] as u8;
                done()
            }
            cmd::GET_TRANSFER_END_INTERRUPT if n.is_empty() => {
                value(self.transfer_end_interrupt.into())
            }
            cmd::GET_TRANSFER_END_EVENT if n.is_empty() => {
                // The title owns the handle it is given and may close it (when it is done
                // with a video, say): then the next one who asks gets a new event.
                let live = self
                    .event
                    .filter(|&h| matches!(ctx.handles.get(h), Some(Object::Event { .. })));
                let handle = live.unwrap_or_else(|| {
                    ctx.handles.insert(Object::Event {
                        signaled: false,
                        reset: ResetType::OneShot,
                    })
                });
                self.event = Some(handle);
                Some(IpcResponse::new(id, &[ok], &[0, handle]))
            }
            cmd::SET_SENDING_Y | cmd::SET_SENDING_YUYV if n.len() == 4 => {
                self.sending[0] = transfer();
                done()
            }
            cmd::SET_SENDING_U if n.len() == 4 => {
                self.sending[1] = transfer();
                done()
            }
            cmd::SET_SENDING_V if n.len() == 4 => {
                self.sending[2] = transfer();
                done()
            }
            cmd::SET_RECEIVING if n.len() == 4 => {
                self.receiving = transfer();
                done()
            }
            // Transfers happen whole at StartConversion, so none is ever in flight.
            cmd::IS_FINISHED_SENDING_YUV
            | cmd::IS_FINISHED_SENDING_Y
            | cmd::IS_FINISHED_SENDING_U
            | cmd::IS_FINISHED_SENDING_V
            | cmd::IS_FINISHED_RECEIVING
                if n.is_empty() =>
            {
                value(1)
            }
            cmd::SET_INPUT_LINE_WIDTH if n.len() == 1 => {
                self.width = n[0] as u16;
                done()
            }
            cmd::GET_INPUT_LINE_WIDTH if n.is_empty() => value(self.width.into()),
            cmd::SET_INPUT_LINES if n.len() == 1 => {
                self.lines = n[0] as u16;
                done()
            }
            cmd::GET_INPUT_LINES if n.is_empty() => value(self.lines.into()),
            cmd::SET_COEFFICIENT_PARAMS if n.len() == 4 => {
                self.coefficients = std::array::from_fn(|i| (n[i / 2] >> (16 * (i % 2))) as u16);
                done()
            }
            cmd::GET_COEFFICIENT_PARAMS if n.is_empty() => {
                let p = pack(self.coefficients);
                Some(IpcResponse::new(id, &[ok, p[0], p[1], p[2], p[3]], &[]))
            }
            cmd::SET_STANDARD_COEFFICIENT if n.len() == 1 => {
                match STANDARD_COEFFICIENTS.get(n[0] as usize) {
                    Some(set) => {
                        self.coefficients = *set;
                        done()
                    }
                    None => None,
                }
            }
            cmd::GET_STANDARD_COEFFICIENT_PARAMS if n.len() == 1 => {
                STANDARD_COEFFICIENTS.get(n[0] as usize).map(|set| {
                    let p = pack(*set);
                    IpcResponse::new(id, &[ok, p[0], p[1], p[2], p[3]], &[])
                })
            }
            cmd::SET_ALPHA if n.len() == 1 => {
                self.alpha = n[0] as u16;
                done()
            }
            cmd::GET_ALPHA if n.is_empty() => value(self.alpha.into()),
            // Dithering is not applied; the weights are kept so they read back.
            cmd::SET_DITHERING_WEIGHT_PARAMS if n.len() == 8 => {
                self.dithering_weights = n.clone();
                done()
            }
            cmd::GET_DITHERING_WEIGHT_PARAMS if n.is_empty() => {
                let mut words = vec![ok];
                words.extend(&self.dithering_weights);
                words.resize(9, 0);
                Some(IpcResponse::new(id, &words, &[]))
            }
            cmd::START_CONVERSION if n.is_empty() => {
                self.convert(ctx)?;
                if let Some(event) = self.event {
                    ctx.signal_event(event);
                }
                done()
            }
            cmd::STOP_CONVERSION if n.is_empty() => done(),
            cmd::IS_BUSY_CONVERSION if n.is_empty() => value(0),
            // SetPackageParameter: the twelve-byte parameter block, one byte or 16-bit field per
            // word (seven words) or packed (three words).
            cmd::SET_PACKAGE_PARAMETER if n.len() == 7 => {
                let mut b = [0u8; 12];
                for i in 0..4 {
                    b[i] = n[i] as u8;
                }
                b[4..6].copy_from_slice(&(n[4] as u16).to_le_bytes());
                b[6..8].copy_from_slice(&(n[5] as u16).to_le_bytes());
                b[8] = n[6] as u8;
                b[10..12].copy_from_slice(&((n[6] >> 16) as u16).to_le_bytes());
                self.set_package(&b);
                done()
            }
            cmd::SET_PACKAGE_PARAMETER if n.len() == 3 => {
                let mut b = [0u8; 12];
                for (chunk, word) in b.as_chunks_mut::<4>().0.iter_mut().zip(n) {
                    chunk.copy_from_slice(&word.to_le_bytes());
                }
                self.set_package(&b);
                done()
            }
            cmd::GET_PACKAGE_PARAMETER if n.is_empty() => {
                let standard = STANDARD_COEFFICIENTS
                    .iter()
                    .position(|set| *set == self.coefficients)
                    .unwrap_or(0) as u32;
                Some(IpcResponse::new(
                    id,
                    &[
                        ok,
                        u32::from_le_bytes([
                            self.input_format,
                            self.output_format,
                            self.rotation,
                            self.block_alignment,
                        ]),
                        u32::from(self.width) | (u32::from(self.lines) << 16),
                        standard | (u32::from(self.alpha) << 16),
                    ],
                    &[],
                ))
            }
            cmd::PING_PROCESS if n.is_empty() => value(0),
            cmd::DRIVER_INITIALIZE | cmd::DRIVER_FINALIZE if n.is_empty() => {
                let event = self.event;
                *self = Self {
                    event,
                    ..Self::default()
                };
                done()
            }
            _ => None,
        };
        Ok(match reply {
            Some(r) => r,
            None => ctx.unsupported_command(Self::NAME, request),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testbed::TestBed;
    use kitsune_memory::Perm;

    const IN: u32 = 0x0030_0000;
    const OUT: u32 = 0x0031_0000;

    fn bed() -> TestBed {
        let mut bed = TestBed::new();
        bed.mem.map_zeroed(IN, 0x1000, Perm::RW).unwrap();
        bed.mem.map_zeroed(OUT, 0x1000, Perm::RW).unwrap();
        bed
    }

    #[test]
    fn grey_levels_convert_to_grey_and_white_reaches_255() {
        let (mut y2r, mut bed) = (Y2r::new(), bed());
        // 2x2 picture, 4:2:0, 8-bit planes: Y = 0, 128, 255, 255; neutral chroma.
        bed.mem.write_bytes(IN, &[0, 128, 255, 255]).unwrap();
        bed.mem.write_bytes(IN + 0x100, &[128]).unwrap();
        bed.mem.write_bytes(IN + 0x200, &[128]).unwrap();
        bed.call(&mut y2r, 0x0001_0040, &[1]);
        bed.call(&mut y2r, 0x0003_0040, &[1]); // RGB24
        bed.call(&mut y2r, 0x001A_0040, &[2]);
        bed.call(&mut y2r, 0x001C_0040, &[2]);
        bed.call(&mut y2r, 0x0020_0040, &[0]);
        bed.call_words(&mut y2r, &[0x0010_0102, IN, 4, 2, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0011_0102, IN + 0x100, 1, 1, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0012_0102, IN + 0x200, 1, 1, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0018_0102, OUT, 12, 6, 0, 0, 0]);
        let r = bed.call(&mut y2r, 0x0026_0000, &[]);
        assert_eq!(r.words(), &[0x0026_0040, 0]);
        let out = bed.mem.read_bytes(OUT, 12).unwrap();
        assert_eq!(&out[..3], &[0, 0, 0]);
        assert!(out[3..6].iter().all(|&c| (127..=129).contains(&c)));
        assert_eq!(&out[6..], &[255; 6]);
    }

    #[test]
    fn colours_gaps_and_the_end_event() {
        let (mut y2r, mut bed) = (Y2r::new(), bed());
        // One red-ish pixel pair in packed YUYV, RGBA output with a gap after every pixel.
        bed.mem.write_bytes(IN, &[81, 90, 81, 240]).unwrap();
        bed.call(&mut y2r, 0x0001_0040, &[4]);
        bed.call(&mut y2r, 0x0003_0040, &[0]);
        bed.call(&mut y2r, 0x001A_0040, &[2]);
        bed.call(&mut y2r, 0x001C_0040, &[1]);
        bed.call(&mut y2r, 0x0020_0040, &[2]);
        bed.call(&mut y2r, 0x0022_0040, &[0xFF]);
        let event = bed.call(&mut y2r, 0x000F_0000, &[]).words()[3];
        bed.call_words(&mut y2r, &[0x0013_0102, IN, 4, 4, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0018_0102, OUT, 8, 4, 4, 0, 0]);
        bed.call(&mut y2r, 0x0026_0000, &[]);
        let out = bed.mem.read_bytes(OUT, 12).unwrap();
        // Alpha, blue, green, red; BT.601 red with range scaling is (255, 0, 0) within rounding.
        assert_eq!(out[0], 0xFF);
        assert!(out[1] < 8 && out[2] < 8 && out[3] > 247, "{out:?}");
        assert_eq!(&out[4..8], &[0; 4], "the gap is left alone");
        assert_eq!(out[8], 0xFF);
        assert!(matches!(
            bed.handles.get(event),
            Some(Object::Event { signaled: true, .. })
        ));
        assert_eq!(bed.call(&mut y2r, 0x0028_0000, &[]).words()[2], 0);
    }

    #[test]
    fn blocks_are_written_in_z_order() {
        let (mut y2r, mut bed) = (Y2r::new(), bed());
        // 8x8 picture whose luma is its pixel index; RGB565 so each pixel is one word.
        let luma: Vec<u8> = (0..64).map(|i| i * 4).collect();
        bed.mem.write_bytes(IN, &luma).unwrap();
        bed.mem.write_bytes(IN + 0x100, &[128; 16]).unwrap();
        bed.call(&mut y2r, 0x0029_01C0, &[1, 3, 0, 1, 8, 8, 0]);
        bed.call_words(&mut y2r, &[0x0010_0102, IN, 64, 8, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0011_0102, IN + 0x100, 16, 4, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0012_0102, IN + 0x100, 16, 4, 0, 0, 0]);
        bed.call_words(&mut y2r, &[0x0018_0102, OUT, 128, 128, 0, 0, 0]);
        bed.call(&mut y2r, 0x0026_0000, &[]);
        let out = bed.mem.read_bytes(OUT, 128).unwrap();
        let green = |i: usize| (u16::from_le_bytes([out[2 * i], out[2 * i + 1]]) >> 5) & 0x3F;
        // Z order: (0,0), (1,0), (0,1), (1,1), (2,0)...; green holds luma >> 2 = pixel index.
        assert_eq!(
            [green(0), green(1), green(2), green(3), green(4)],
            [0, 1, 8, 9, 2]
        );
        assert_eq!(green(63), 63);
    }

    #[test]
    fn a_snapshot_keeps_the_parameters_and_an_empty_one_resets_them() {
        use kitsune_memory::state::{Reader, Writer};
        let (mut y2r, mut bed) = (Y2r::new(), bed());
        bed.call(
            &mut y2r,
            0x0029_01C0,
            &[1, 3, 0, 1, 400, 240, 2 | (0xFF << 16)],
        );
        bed.call_words(
            &mut y2r,
            &[0x0018_0102, OUT, 128, 0xFFFF_0080, 0xFFFF_0E00, 0, 0],
        );
        let event = bed.call(&mut y2r, 0x000F_0000, &[]).words()[3];
        let mut w = Writer::new();
        y2r.save_state(&mut w, &mut bed.mem).unwrap();
        let blob = w.into_bytes();
        let mut restored = Y2r::new();
        restored.load_state(&mut Reader::new(&blob)).unwrap();
        assert_eq!((restored.width, restored.lines), (400, 240));
        assert_eq!(restored.coefficients, STANDARD_COEFFICIENTS[2]);
        assert_eq!(restored.receiving, y2r.receiving);
        assert_eq!(
            (restored.receiving.unit, restored.receiving.gap),
            (0x80, 0xE00)
        );
        assert_eq!(restored.event, Some(event));
        restored.load_state(&mut Reader::new(&[])).unwrap();
        assert_eq!((restored.width, restored.event), (0, None));
    }

    #[test]
    fn other_commands_are_reported() {
        let (mut y2r, mut bed) = (Y2r::new(), bed());
        let r = bed.call(&mut y2r, 0x0030_0000, &[]);
        assert_eq!(r.words()[1], ResultCode::INVALID_COMMAND_HEADER.0);
        assert_eq!(bed.events.len(), 1);
    }
}
