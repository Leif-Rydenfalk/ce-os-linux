//! Pure-Rust ISO/IEC 18004 QR Code encoder (Byte mode, EC Level M, Versions 1..=10)
//! with zero external crate dependencies + native `iced::widget::canvas` renderer.
//! Used for real scannable M-Pesa payment QR codes in `ce-ai-openclaw`.

use iced::mouse;
use iced::widget::canvas::{self, Cache, Frame, Geometry, Path};
use iced::{Color, Point, Rectangle, Renderer, Size, Theme};

/// (version, total_codewords, ec_codewords_per_block, num_blocks_g1, data_cw_g1, num_blocks_g2, data_cw_g2, alignment_centers)
struct QrVersionSpec {
    version: usize,
    size: usize,
    ec_per_block: usize,
    g1_blocks: usize,
    g1_data: usize,
    g2_blocks: usize,
    g2_data: usize,
    align: &'static [usize],
}

// ISO/IEC 18004 Table 9 — Error Correction Level M (15% recovery), Versions 1..=10
const VERSION_SPECS_M: &[QrVersionSpec] = &[
    QrVersionSpec { version: 1, size: 21, ec_per_block: 10, g1_blocks: 1, g1_data: 16, g2_blocks: 0, g2_data: 0, align: &[] },
    QrVersionSpec { version: 2, size: 25, ec_per_block: 16, g1_blocks: 1, g1_data: 28, g2_blocks: 0, g2_data: 0, align: &[6, 18] },
    QrVersionSpec { version: 3, size: 29, ec_per_block: 26, g1_blocks: 1, g1_data: 44, g2_blocks: 0, g2_data: 0, align: &[6, 22] },
    QrVersionSpec { version: 4, size: 33, ec_per_block: 18, g1_blocks: 2, g1_data: 32, g2_blocks: 0, g2_data: 0, align: &[6, 26] },
    QrVersionSpec { version: 5, size: 37, ec_per_block: 24, g1_blocks: 2, g1_data: 43, g2_blocks: 0, g2_data: 0, align: &[6, 30] },
    QrVersionSpec { version: 6, size: 41, ec_per_block: 16, g1_blocks: 4, g1_data: 27, g2_blocks: 0, g2_data: 0, align: &[6, 34] },
    QrVersionSpec { version: 7, size: 45, ec_per_block: 18, g1_blocks: 4, g1_data: 31, g2_blocks: 0, g2_data: 0, align: &[6, 22, 38] },
    QrVersionSpec { version: 8, size: 49, ec_per_block: 22, g1_blocks: 2, g1_data: 38, g2_blocks: 2, g2_data: 39, align: &[6, 24, 42] },
    QrVersionSpec { version: 9, size: 53, ec_per_block: 22, g1_blocks: 3, g1_data: 36, g2_blocks: 2, g2_data: 37, align: &[6, 26, 46] },
    QrVersionSpec { version: 10, size: 57, ec_per_block: 26, g1_blocks: 4, g1_data: 43, g2_blocks: 1, g2_data: 44, align: &[6, 28, 50] },
];

// Precomputed 15-bit format strings for EC Level M (00) and masks 0..=7 (BCH(15,5) ^ 0x5412)
const FORMAT_BITS_M: [u16; 8] = [
    0x5412, 0x5125, 0x5E7C, 0x5B4B, 0x45F9, 0x40CE, 0x4F97, 0x4AA0,
];

// Precomputed 18-bit version info for versions 7..=10 (Golay(18,6))
const VERSION_INFO_7_10: [u32; 4] = [0x07C94, 0x085BC, 0x09A99, 0x0A4D3];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrMatrix {
    pub version: usize,
    pub size: usize,
    pub modules: Vec<bool>, // row-major: modules[y * size + x] == true => dark
}

impl QrMatrix {
    pub fn encode(data: &str) -> Result<Self, String> {
        Self::encode_bytes(data.as_bytes())
    }

    pub fn encode_bytes(bytes: &[u8]) -> Result<Self, String> {
        let spec = VERSION_SPECS_M
            .iter()
            .find(|s| {
                let total_data = s.g1_blocks * s.g1_data + s.g2_blocks * s.g2_data;
                let count_bits = if s.version <= 9 { 8 } else { 16 };
                let needed_bits = 4 + count_bits + bytes.len() * 8;
                needed_bits <= total_data * 8
            })
            .ok_or_else(|| format!("QR payload too long ({} bytes, max 213)", bytes.len()))?;

        let total_data_cw = spec.g1_blocks * spec.g1_data + spec.g2_blocks * spec.g2_data;
        let mut bits: Vec<bool> = Vec::with_capacity(total_data_cw * 8);
        // Mode indicator: Byte = 0100
        push_bits(&mut bits, 0b0100, 4);
        let count_bits = if spec.version <= 9 { 8 } else { 16 };
        push_bits(&mut bits, bytes.len() as u32, count_bits);
        for &b in bytes {
            push_bits(&mut bits, b as u32, 8);
        }
        // Terminator (up to 4 zero bits)
        let cap_bits = total_data_cw * 8;
        let term = (cap_bits - bits.len()).min(4);
        push_bits(&mut bits, 0, term);
        // Pad to byte boundary
        while bits.len() % 8 != 0 {
            bits.push(false);
        }
        let mut data_cw: Vec<u8> = Vec::with_capacity(total_data_cw);
        for chunk in bits.chunks(8) {
            let mut v = 0u8;
            for &bit in chunk {
                v = (v << 1) | u8::from(bit);
            }
            data_cw.push(v);
        }
        // Pad bytes 0xEC, 0x11 alternating
        let mut pad_toggle = false;
        while data_cw.len() < total_data_cw {
            data_cw.push(if pad_toggle { 0x11 } else { 0xEC });
            pad_toggle = !pad_toggle;
        }

        // Split into RS blocks & compute EC codewords
        let mut data_blocks: Vec<Vec<u8>> = Vec::new();
        let mut ec_blocks: Vec<Vec<u8>> = Vec::new();
        let gen = rs_generator(spec.ec_per_block);
        let mut pos = 0usize;
        for _ in 0..spec.g1_blocks {
            let blk = data_cw[pos..pos + spec.g1_data].to_vec();
            pos += spec.g1_data;
            ec_blocks.push(rs_remainder(&blk, &gen));
            data_blocks.push(blk);
        }
        for _ in 0..spec.g2_blocks {
            let blk = data_cw[pos..pos + spec.g2_data].to_vec();
            pos += spec.g2_data;
            ec_blocks.push(rs_remainder(&blk, &gen));
            data_blocks.push(blk);
        }

        // Interleave data codewords, then EC codewords
        let max_data_len = spec.g1_data.max(spec.g2_data);
        let mut interleaved = Vec::with_capacity(
            total_data_cw + (spec.g1_blocks + spec.g2_blocks) * spec.ec_per_block,
        );
        for i in 0..max_data_len {
            for blk in &data_blocks {
                if i < blk.len() {
                    interleaved.push(blk[i]);
                }
            }
        }
        for i in 0..spec.ec_per_block {
            for ec in &ec_blocks {
                interleaved.push(ec[i]);
            }
        }

        let n = spec.size;
        let mut base = vec![false; n * n];
        let mut is_func = vec![false; n * n];

        // Finder patterns + separators
        place_finder(&mut base, &mut is_func, n, 0, 0);
        place_finder(&mut base, &mut is_func, n, n - 7, 0);
        place_finder(&mut base, &mut is_func, n, 0, n - 7);

        // Timing patterns
        for i in 8..(n - 8) {
            let dark = i % 2 == 0;
            set_func(&mut base, &mut is_func, n, i, 6, dark);
            set_func(&mut base, &mut is_func, n, 6, i, dark);
        }

        // Alignment patterns
        for &cy in spec.align {
            for &cx in spec.align {
                if (cx <= 8 && cy <= 8)
                    || (cx >= n - 9 && cy <= 8)
                    || (cx <= 8 && cy >= n - 9)
                {
                    continue;
                }
                for dy in -2isize..=2 {
                    for dx in -2isize..=2 {
                        let dist = dx.abs().max(dy.abs());
                        let dark = dist != 1;
                        set_func(
                            &mut base,
                            &mut is_func,
                            n,
                            (cx as isize + dx) as usize,
                            (cy as isize + dy) as usize,
                            dark,
                        );
                    }
                }
            }
        }

        // Reserve format info areas & dark module
        for i in 0..9 {
            if i != 6 {
                reserve_func(&mut is_func, n, 8, i);
                reserve_func(&mut is_func, n, i, 8);
            }
        }
        for i in (n - 8)..n {
            reserve_func(&mut is_func, n, 8, i);
            reserve_func(&mut is_func, n, i, 8);
        }
        set_func(&mut base, &mut is_func, n, 8, n - 8, true);

        // Version info (versions 7..=10)
        if spec.version >= 7 {
            let vbits = VERSION_INFO_7_10[spec.version - 7];
            for i in 0..18 {
                let dark = ((vbits >> i) & 1) != 0;
                let a = i / 3;
                let b = n - 11 + (i % 3);
                set_func(&mut base, &mut is_func, n, a, b, dark);
                set_func(&mut base, &mut is_func, n, b, a, dark);
            }
        }

        // Place data bits in upward/downward zigzag columns
        let mut bit_idx = 0usize;
        let total_bits = interleaved.len() * 8;
        let mut right = n as isize - 1;
        let mut upward = true;
        while right >= 1 {
            if right == 6 {
                right -= 1;
            }
            for step in 0..n {
                let y = if upward { n - 1 - step } else { step };
                for dx in 0..2 {
                    let x = (right - dx) as usize;
                    if !is_func[y * n + x] {
                        let dark = if bit_idx < total_bits {
                            let cw = interleaved[bit_idx / 8];
                            ((cw >> (7 - (bit_idx % 8))) & 1) != 0
                        } else {
                            false
                        };
                        base[y * n + x] = dark;
                        bit_idx += 1;
                    }
                }
            }
            upward = !upward;
            right -= 2;
        }

        // Evaluate all 8 masks and pick lowest penalty
        let mut best_modules = base.clone();
        let mut best_penalty = usize::MAX;
        for mask in 0..8usize {
            let mut cand = base.clone();
            for y in 0..n {
                for x in 0..n {
                    if !is_func[y * n + x] && mask_bit(mask, x, y) {
                        cand[y * n + x] = !cand[y * n + x];
                    }
                }
            }
            write_format_bits(&mut cand, n, FORMAT_BITS_M[mask]);
            let pen = penalty_score(&cand, n);
            if pen < best_penalty {
                best_penalty = pen;
                best_modules = cand;
            }
        }

        Ok(Self {
            version: spec.version,
            size: n,
            modules: best_modules,
        })
    }

    pub fn get(&self, x: usize, y: usize) -> bool {
        self.modules[y * self.size + x]
    }

    pub fn to_ascii(&self) -> String {
        let mut out = String::new();
        for y in 0..self.size {
            for x in 0..self.size {
                out.push_str(if self.get(x, y) { "##" } else { "  " });
            }
            out.push('\n');
        }
        out
    }
}

fn push_bits(out: &mut Vec<bool>, val: u32, len: usize) {
    for i in (0..len).rev() {
        out.push(((val >> i) & 1) != 0);
    }
}

fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut res = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            res ^= a;
        }
        let hi = (a & 0x80) != 0;
        a <<= 1;
        if hi {
            a ^= 0x1D; // primitive polynomial x^8 + x^4 + x^3 + x^2 + 1
        }
        b >>= 1;
    }
    res
}

fn rs_generator(degree: usize) -> Vec<u8> {
    let mut poly = vec![0u8; degree];
    poly[degree - 1] = 1;
    let mut root = 1u8;
    for _ in 0..degree {
        for j in 0..degree {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < degree {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn rs_remainder(data: &[u8], gen: &[u8]) -> Vec<u8> {
    let mut rem = vec![0u8; gen.len()];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[gen.len() - 1] = 0;
        for (r, &g) in rem.iter_mut().zip(gen.iter()) {
            *r ^= gf_mul(g, factor);
        }
    }
    rem
}

fn set_func(grid: &mut [bool], is_func: &mut [bool], n: usize, x: usize, y: usize, dark: bool) {
    if x < n && y < n {
        grid[y * n + x] = dark;
        is_func[y * n + x] = true;
    }
}

fn reserve_func(is_func: &mut [bool], n: usize, x: usize, y: usize) {
    if x < n && y < n {
        is_func[y * n + x] = true;
    }
}

fn place_finder(grid: &mut [bool], is_func: &mut [bool], n: usize, ox: usize, oy: usize) {
    for dy in -1isize..=7 {
        for dx in -1isize..=7 {
            let x = ox as isize + dx;
            let y = oy as isize + dy;
            if x < 0 || y < 0 || x >= n as isize || y >= n as isize {
                continue;
            }
            let in_box = (0..=6).contains(&dx) && (0..=6).contains(&dy);
            let dark = in_box
                && (dx == 0
                    || dx == 6
                    || dy == 0
                    || dy == 6
                    || ((2..=4).contains(&dx) && (2..=4).contains(&dy)));
            set_func(grid, is_func, n, x as usize, y as usize, dark);
        }
    }
}

fn mask_bit(mask: usize, x: usize, y: usize) -> bool {
    match mask {
        0 => (x + y) % 2 == 0,
        1 => y % 2 == 0,
        2 => x % 3 == 0,
        3 => (x + y) % 3 == 0,
        4 => ((y / 2) + (x / 3)) % 2 == 0,
        5 => ((x * y) % 2) + ((x * y) % 3) == 0,
        6 => (((x * y) % 2) + ((x * y) % 3)) % 2 == 0,
        7 => (((x + y) % 2) + ((x * y) % 3)) % 2 == 0,
        _ => false,
    }
}

fn write_format_bits(grid: &mut [bool], n: usize, bits: u16) {
    let bit = |i: usize| ((bits >> i) & 1) != 0;
    // Top-left around finder
    for i in 0..=5 {
        grid[i * n + 8] = bit(i);
    }
    grid[7 * n + 8] = bit(6);
    grid[8 * n + 8] = bit(7);
    grid[8 * n + 7] = bit(8);
    for i in 9..15 {
        grid[8 * n + (14 - i)] = bit(i);
    }
    // Right & bottom-left copies
    for i in 0..8 {
        grid[8 * n + (n - 1 - i)] = bit(i);
    }
    for i in 8..15 {
        grid[(n - 15 + i) * n + 8] = bit(i);
    }
    grid[(n - 8) * n + 8] = true;
}

fn penalty_score(grid: &Vec<bool>, n: usize) -> usize {
    let mut score = 0usize;
    // Rule 1: adjacent runs >= 5
    for y in 0..n {
        let mut run = 1usize;
        for x in 1..n {
            if grid[y * n + x] == grid[y * n + x - 1] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    for x in 0..n {
        let mut run = 1usize;
        for y in 1..n {
            if grid[y * n + x] == grid[(y - 1) * n + x] {
                run += 1;
                if run == 5 {
                    score += 3;
                } else if run > 5 {
                    score += 1;
                }
            } else {
                run = 1;
            }
        }
    }
    // Rule 2: 2x2 blocks
    for y in 0..(n - 1) {
        for x in 0..(n - 1) {
            let c = grid[y * n + x];
            if c == grid[y * n + x + 1]
                && c == grid[(y + 1) * n + x]
                && c == grid[(y + 1) * n + x + 1]
            {
                score += 3;
            }
        }
    }
    // Rule 4: dark ratio balance
    let dark = grid.iter().filter(|&&b| b).count();
    let pct = (dark * 100) / (n * n);
    let diff = pct.abs_diff(50) / 5;
    score + diff * 10
}

/// Native `iced` Canvas program that draws a crisp, scannable QR code with quiet zone.
pub struct QrCanvas {
    pub matrix: QrMatrix,
    cache: Cache,
}

impl QrCanvas {
    pub fn new(matrix: QrMatrix) -> Self {
        Self {
            matrix,
            cache: Cache::new(),
        }
    }
}

impl<Message> canvas::Program<Message> for QrCanvas {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let geom = self.cache.draw(renderer, bounds.size(), |frame: &mut Frame| {
            // Pure white quiet zone background (mandatory for reliable mobile M-Pesa scanning!)
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), Color::WHITE);
            let quiet = 4usize;
            let total_mods = self.matrix.size + quiet * 2;
            let side = bounds.width.min(bounds.height);
            let cell = (side / total_mods as f32).floor().max(1.0);
            let qr_px = cell * total_mods as f32;
            let ox = (bounds.width - qr_px) / 2.0;
            let oy = (bounds.height - qr_px) / 2.0;
            let dark_ink = Color::from_rgb8(0x11, 0x16, 0x12);

            for y in 0..self.matrix.size {
                for x in 0..self.matrix.size {
                    if self.matrix.get(x, y) {
                        let px = ox + (x + quiet) as f32 * cell;
                        let py = oy + (y + quiet) as f32 * cell;
                        let rect = Path::rectangle(Point::new(px, py), Size::new(cell, cell));
                        frame.fill(&rect, dark_ink);
                    }
                }
            }
        });
        vec![geom]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_mpesa_qr_with_valid_finder_patterns() {
        let payload = "MPESA|TILL|174379|KES=250|REF=CEAI-1001|ACCT=ce-demo";
        let qr = QrMatrix::encode(payload).expect("encode mpesa QR");
        assert!(qr.version >= 2 && qr.version <= 10);
        assert_eq!(qr.modules.len(), qr.size * qr.size);
        // Verify top-left 7x7 finder outer border & 3x3 center dark
        for i in 0..7 {
            assert!(qr.get(i, 0), "top border x={i}");
            assert!(qr.get(i, 6), "bottom border x={i}");
            assert!(qr.get(0, i), "left border y={i}");
            assert!(qr.get(6, i), "right border y={i}");
        }
        assert!(qr.get(3, 3));
        // Dark module at (8, size - 8)
        assert!(qr.get(8, qr.size - 8));
        // Non-trivial balance of light & dark modules
        let dark = qr.modules.iter().filter(|&&b| b).count();
        assert!(dark > qr.modules.len() / 4 && dark < (qr.modules.len() * 3) / 4);
    }

    #[test]
    fn rejects_oversized_payload_cleanly() {
        let huge = "A".repeat(300);
        assert!(QrMatrix::encode(&huge).is_err());
    }
}
