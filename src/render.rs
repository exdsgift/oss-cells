//! The colony: one cell per owner, laid out once and animated as a seamless loop. Bodies are drawn
//! in git-koi's pixel-art style (a 256² native grid, a 1 px dark outline, light quantised onto a
//! 5-step ramp with a 4×4 ordered dither, scaled 2× nearest) and fuse through gooey bridges; each
//! owner's logo sits crisp, at full resolution, inside a wobbling pixel-art nucleus.

use crate::collect::{Snapshot, Source};
use crate::logo::{self, Rgb};
use image::RgbaImage;
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::f64::consts::TAU;
use std::fmt;
use std::path::{Component, Path};

/// Side of the GIF in pixels, which is also the layout space.
pub const SIDE: usize = 512;
/// Side of the native pixel grid the bodies are drawn on; each native pixel is 2×2 in the GIF.
const NATIVE: usize = SIDE / 2;
/// Frames in the loop: 8 s at 15 fps, like git-koi's koi.
pub const FRAMES: usize = 120;
/// Frames per second.
pub const FPS: usize = 15;
/// Cells drawn unless asked otherwise, and the most a colony holds: each one takes a share of the
/// 255 colours a GIF frame can show.
pub const DEFAULT_MAX_CELLS: usize = 12;
/// See [`DEFAULT_MAX_CELLS`].
pub const MAX_CELLS: usize = 16;

/// Radius, in layout pixels before the colony is fitted to the canvas, of the cell with the
/// fewest contributions and of the one with the most.
const R_MIN: f64 = 26.0;
const R_MAX: f64 = 92.0;
/// Room left round the colony for drift, breathing and wobble, so nothing reaches the border.
const MARGIN: f64 = 24.0;
/// Viscosity of the smooth minimum that fuses the cells: the larger, the thicker the bridges.
const VISCOSITY: f64 = 8.0;
/// A cell farther than this from a pixel, in layout pixels, adds nothing to the pixel's field.
const FIELD_REACH: f64 = 50.0;
/// How far a cell drifts from its home, in layout pixels.
const DRIFT: f64 = 8.0;
/// How much a cell swells and shrinks as it breathes, as a share of its radius.
const BREATH: f64 = 0.04;
/// Amplitude of the membrane's three-lobed and two-lobed undulations, and of the nucleus's.
const MEMBRANE_LOBES3: f64 = 0.035;
const MEMBRANE_LOBES2: f64 = 0.025;
const NUCLEUS_WOBBLE: f64 = 0.05;
/// The body's bevelled dome: how far in from the edge it rises, and how high, in layout pixels.
const BEVEL_DEPTH: f64 = 18.0;
const DOME_HEIGHT: f64 = 9.0;
/// Pixels within this distance of the edge, in layout pixels, are the dark outline.
const OUTLINE: f64 = 2.2;
/// The nucleus's radius, as a share of the cell's.
const NUCLEUS: f64 = 0.62;
/// A mark's long side, as a share of the cell's radius: its diagonal fits inside the nucleus.
const MARK: f64 = 0.74;
/// A photo's side, as a share of the cell's radius: it covers the wobbling nucleus.
const PHOTO: f64 = 1.43;
/// Mark pixels more transparent than this let the nucleus show through.
const MARK_ALPHA: u8 = 24;
/// A monogram fills this share of the nucleus's radius with its two letters.
const MONOGRAM_FILL: f64 = 0.85;
/// Half the diagonal of the 11×7 block two 5×7 glyphs and their gap take, in glyph pixels.
const MONOGRAM_HALF_DIAGONAL: f64 = 6.52;
/// The most colours one logo keeps.
const MAX_FACE_COLOURS: usize = 16;
/// Colours a GIF frame can show besides the transparent index.
const GIF_COLOURS: usize = 255;

/// Steps of a cell's ramp, dark to light. A nucleus's four tones use the first four positions:
/// keyline, shadow, fill and light.
const KEYLINE: usize = 0;
const SHADOW: usize = 1;
const MID: usize = 2;
const LIGHT: usize = 3;
const HIGHLIGHT: usize = 4;

/// The 4×4 Bayer matrix for ordered dithering.
const BAYER: [u8; 16] = [0, 8, 2, 10, 12, 4, 14, 6, 3, 11, 1, 9, 15, 7, 13, 5];

/// The dither threshold at a native pixel, between 0 and 1.
fn bayer(x: usize, y: usize) -> f64 {
    (BAYER[(y & 3) * 4 + (x & 3)] as f64 + 0.5) / 16.0
}

/// Why a colony could not be drawn.
#[derive(Debug)]
pub enum RenderError {
    /// The snapshot holds no owner to draw.
    NoCells,
    /// More cells were asked for than a colony holds.
    TooManyCells(usize),
    /// The cells' own colours leave too few for their logos.
    PaletteFull,
    /// A frame came out with more colours than one GIF palette holds.
    FrameColours(usize),
    /// The GIF encoder failed.
    Gif(gif::EncodingError),
}

impl fmt::Display for RenderError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoCells => f.write_str(
                "there are no public contributions to other accounts' repositories to draw",
            ),
            Self::TooManyCells(n) => {
                write!(f, "{n} cells asked for; a colony holds at most {MAX_CELLS}")
            }
            Self::PaletteFull => f.write_str("too many cells for one GIF palette"),
            Self::FrameColours(frame) => {
                write!(f, "frame {frame} has more than {GIF_COLOURS} colours")
            }
            Self::Gif(e) => write!(f, "could not encode the GIF: {e}"),
        }
    }
}

impl std::error::Error for RenderError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Gif(e) => Some(e),
            _ => None,
        }
    }
}

impl From<gif::EncodingError> for RenderError {
    fn from(e: gif::EncodingError) -> Self {
        Self::Gif(e)
    }
}

/// What one cell is made from.
pub struct Member {
    /// Owner login, the seed for the cell's motion.
    pub owner: String,
    /// Contributions, which size the cell.
    pub count: u32,
    /// The decoded logo and where it came from: a site icon is drawn as a mark, an avatar as a
    /// photo. None, or GitHub's default identicon, gives a monogram.
    pub logo: Option<(RgbaImage, Source)>,
}

/// A laid-out colony, ready to draw at any point of its loop.
pub struct Colony {
    cells: Vec<Cell>,
}

/// A circle in layout space.
#[derive(Clone, Copy, Debug)]
struct Circle {
    x: f64,
    y: f64,
    r: f64,
}

/// How a cell moves. Phases are shares of a turn; every term advances by whole turns per loop,
/// so the loop closes without a seam.
struct Motion {
    drift_x: f64,
    drift_y: f64,
    breath: f64,
    spin: f64,
    counter_spin: f64,
    /// Turns per loop of the drift along x and along y: 1 or 2.
    drift_turns: [f64; 2],
}

impl Motion {
    /// The motion seeded by the owner's login, so a cell keeps it from one day to the next.
    fn of(owner: &str) -> Motion {
        let mut rng = Rng(logo::fnv1a(owner));
        let [drift_x, drift_y, breath, spin, counter_spin] = [(); 5].map(|_| rng.next());
        let drift_turns = [(); 2].map(|_| 1.0 + (rng.next() * 2.0).floor());
        Motion {
            drift_x,
            drift_y,
            breath,
            spin,
            counter_spin,
            drift_turns,
        }
    }
}

/// One cell, laid out and coloured.
struct Cell {
    motion: Motion,
    home: Circle,
    /// The body's 5-step ramp, dark to light.
    ramp: [Rgb; 5],
    /// The nucleus's keyline, shadow, fill and light.
    tones: [Rgb; 4],
    face: Face,
}

/// What sits inside a nucleus.
enum Face {
    /// The bare mark in GIF pixels, centred on the nucleus; None lets the nucleus show through.
    Mark {
        width: usize,
        height: usize,
        px: Vec<Option<Rgb>>,
    },
    /// An avatar in GIF pixels, clipped to the nucleus.
    Photo { side: usize, px: Vec<Rgb> },
    /// Up to two letters in native pixels, for an owner with no usable logo.
    Monogram(Vec<usize>),
}

impl Face {
    /// Width and height in GIF pixels of a face stamped at full resolution; None for a monogram,
    /// which the nucleus draws in native pixels.
    fn size(&self) -> Option<(usize, usize)> {
        match self {
            Face::Mark { width, height, .. } => Some((*width, *height)),
            Face::Photo { side, .. } => Some((*side, *side)),
            Face::Monogram(_) => None,
        }
    }

    /// The colour at (`x`, `y`) of a stamped face; None where the nucleus shows through.
    fn at(&self, x: usize, y: usize) -> Option<Rgb> {
        match self {
            Face::Mark { width, px, .. } => px[y * width + x],
            Face::Photo { side, px } => Some(px[y * side + x]),
            Face::Monogram(_) => None,
        }
    }
}

/// A cell before its face's colours are cut down to the colony's budget.
struct Draft {
    motion: Motion,
    home: Circle,
    ramp: [Rgb; 5],
    tones: [Rgb; 4],
    face: DraftFace,
}

/// A face at full colour.
enum DraftFace {
    Mark(RgbaImage),
    Photo { side: usize, px: Vec<[f64; 3]> },
    Monogram(Vec<usize>),
}

impl Draft {
    /// Plans the cell for `member` at `home`: its motion, its colours from the logo, and its face.
    fn new(member: &Member, home: Circle) -> Draft {
        let monogram = || {
            (
                logo::monogram_brand(&member.owner),
                DraftFace::Monogram(letters(&member.owner)),
                false,
            )
        };
        let (brand, face, light_mark) = match &member.logo {
            Some((img, Source::Site)) => match logo::mark(img, (MARK * home.r).round() as u32) {
                Some((mark, light)) => (logo::brand(img), DraftFace::Mark(mark), light),
                None => monogram(),
            },
            Some((img, Source::Avatar)) if !logo::is_identicon(img) => {
                let side = (PHOTO * home.r).round() as u32;
                let px = logo::photo(img, side);
                let face = DraftFace::Photo {
                    side: side as usize,
                    px,
                };
                (logo::brand(img), face, false)
            }
            _ => monogram(),
        };
        let ramp = logo::ramp_from(brand);
        Draft {
            motion: Motion::of(&member.owner),
            home,
            ramp,
            tones: logo::tones(&ramp, light_mark),
            face,
        }
    }

    /// The finished cell, its face cut down to at most `budget` colours.
    fn finish(self, budget: usize) -> Cell {
        let face = match self.face {
            DraftFace::Mark(img) => {
                let visible: Vec<(usize, [f64; 3])> = img
                    .pixels()
                    .enumerate()
                    .filter(|(_, p)| p[3] >= MARK_ALPHA)
                    .map(|(i, p)| (i, logo::over(p.0, self.tones[MID])))
                    .collect();
                let colours: Vec<[f64; 3]> = visible.iter().map(|&(_, c)| c).collect();
                let mut px = vec![None; img.pixels().len()];
                for (&(i, _), c) in visible.iter().zip(logo::quantize(&colours, budget)) {
                    px[i] = Some(c);
                }
                Face::Mark {
                    width: img.width() as usize,
                    height: img.height() as usize,
                    px,
                }
            }
            DraftFace::Photo { side, px } => Face::Photo {
                side,
                px: logo::quantize(&px, budget),
            },
            DraftFace::Monogram(text) => Face::Monogram(text),
        };
        Cell {
            motion: self.motion,
            home: self.home,
            ramp: self.ramp,
            tones: self.tones,
            face,
        }
    }
}

impl Colony {
    /// The `max_cells` owners with the most contributions in a collected snapshot, with their logos
    /// read from `dir`. A logo that is missing or unreadable becomes a monogram.
    pub fn load(snapshot: &Snapshot, dir: &Path, max_cells: usize) -> Result<Colony, RenderError> {
        let members = snapshot
            .cells
            .iter()
            .take(max_cells)
            .map(|owner| Member {
                owner: owner.owner.clone(),
                count: owner.count,
                logo: owner.logo.as_ref().and_then(|logo| {
                    let image = read_logo(dir, &logo.path)?;
                    Some((image, logo.source))
                }),
            })
            .collect();
        Colony::new(members)
    }

    /// Sizes, packs and colours the cells, and fits every logo into the colours a frame has left.
    pub fn new(members: Vec<Member>) -> Result<Colony, RenderError> {
        if members.is_empty() {
            return Err(RenderError::NoCells);
        }
        if members.len() > MAX_CELLS {
            return Err(RenderError::TooManyCells(members.len()));
        }
        let most = members.iter().map(|m| m.count).max().unwrap_or(1).max(1) as f64;
        let radii: Vec<f64> = members
            .iter()
            .map(|m| R_MIN + (R_MAX - R_MIN) * (m.count as f64).ln_1p() / most.ln_1p())
            .collect();
        let drafts: Vec<Draft> = members
            .iter()
            .zip(pack(&radii))
            .map(|(member, home)| Draft::new(member, home))
            .collect();
        // Every body colour can be on screen at once; the faces share what is left.
        let body: HashSet<Rgb> = drafts
            .iter()
            .flat_map(|d| d.ramp.iter().chain(&d.tones).copied())
            .collect();
        let faces = drafts
            .iter()
            .filter(|d| !matches!(d.face, DraftFace::Monogram(_)))
            .count()
            .max(1);
        let budget = ((GIF_COLOURS - body.len()) / faces).min(MAX_FACE_COLOURS);
        if budget < 2 {
            return Err(RenderError::PaletteFull);
        }
        let cells = drafts.into_iter().map(|d| d.finish(budget)).collect();
        Ok(Colony { cells })
    }

    /// The colony at loop time `t` (0 to 1, where 1 is 0 again): SIDE² pixels, None for
    /// transparent.
    pub fn frame(&self, t: f64) -> Vec<Option<Rgb>> {
        let live: Vec<Live> = self.cells.iter().map(|c| c.live(t)).collect();
        // The fused field: a signed distance to the colony's edge (negative inside), which cell
        // is nearest, and the dome's height, per native pixel.
        let (mut field, mut nearest, mut height) = (
            vec![99.0; NATIVE * NATIVE],
            vec![0usize; NATIVE * NATIVE],
            vec![0.0; NATIVE * NATIVE],
        );
        for y in 0..NATIVE {
            for x in 0..NATIVE {
                let o = y * NATIVE + x;
                let (px, py) = ((x as f64 + 0.5) * 2.0, (y as f64 + 0.5) * 2.0);
                let (mut sum, mut best) = (0.0, f64::INFINITY);
                for (i, cell) in live.iter().enumerate() {
                    let (dx, dy) = (px - cell.x, py - cell.y);
                    let dd = dx.hypot(dy);
                    let d = dd - cell.r * cell.membrane(dx, dy, dd);
                    if d > FIELD_REACH {
                        continue;
                    }
                    // An exponential smooth minimum: where cells meet, it bridges them.
                    sum += (-d / VISCOSITY).exp();
                    if d < best {
                        (best, nearest[o]) = (d, i);
                    }
                }
                if sum > 0.0 {
                    field[o] = -VISCOSITY * sum.ln();
                }
                let rise = (-field[o] / BEVEL_DEPTH).clamp(0.0, 1.0);
                height[o] = if field[o] >= 0.0 {
                    0.0
                } else {
                    DOME_HEIGHT * (1.0 - (1.0 - rise).powi(2))
                };
            }
        }
        let mut native = vec![None; NATIVE * NATIVE];
        for y in 0..NATIVE {
            for x in 0..NATIVE {
                let o = y * NATIVE + x;
                if field[o] >= 0.0 {
                    continue;
                }
                let owner = Some(&nearest[o]);
                let step = if field[o] > -OUTLINE {
                    KEYLINE
                } else if nearest.get(o + 1) != owner || nearest.get(o + NATIVE) != owner {
                    SHADOW // the wall where two cells fuse
                } else {
                    shade(&height, o, bayer(x, y))
                };
                native[o] = Some(self.cells[nearest[o]].ramp[step]);
            }
        }
        // Which cell's photo shows through each native pixel, if any.
        let mut photo_at = vec![None; NATIVE * NATIVE];
        for (i, (cell, now)) in self.cells.iter().zip(&live).enumerate() {
            cell.nucleus(now, i, &mut native, &mut photo_at);
        }
        let mut out = vec![None; SIDE * SIDE];
        for (y, row) in out.as_chunks_mut::<SIDE>().0.iter_mut().enumerate() {
            for (x, p) in row.iter_mut().enumerate() {
                *p = native[(y / 2) * NATIVE + x / 2];
            }
        }
        for (i, (cell, now)) in self.cells.iter().zip(&live).enumerate() {
            cell.stamp_face(now, i, &photo_at, &mut out);
        }
        out
    }
}

/// Reads and decodes the logo at `path`, relative to the snapshot's `dir`. None for a path that
/// is absolute or leaves `dir`, and for a file that is missing or not a logo.
fn read_logo(dir: &Path, path: &str) -> Option<RgbaImage> {
    let path = Path::new(path);
    if !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return None;
    }
    logo::decode(&std::fs::read(dir.join(path)).ok()?)
}

/// The ramp step of a body pixel lit from the top-left: a dithered specular highlight, else the
/// diffuse light spread over the shadow, mid and light steps.
fn shade(height: &[f64], o: usize, dither: f64) -> usize {
    let (diffuse, specular) = light(height, o);
    if specular + (dither - 0.5) * 0.5 > 0.45 {
        HIGHLIGHT
    } else {
        SHADOW + (diffuse * 2.4 + dither - 0.2).floor().clamp(0.0, 2.0) as usize
    }
}

/// A cell at one moment of the loop.
struct Live {
    x: f64,
    y: f64,
    r: f64,
    /// (cos, sin) of the phase turning forwards, and of the one turning backwards.
    spin: (f64, f64),
    counter_spin: (f64, f64),
}

impl Live {
    /// The membrane's radius at direction (`dx`, `dy`), of length `dd`, as a share of the cell's:
    /// a three-lobed undulation turning one way and a two-lobed one turning the other.
    fn membrane(&self, dx: f64, dy: f64, dd: f64) -> f64 {
        if dd < 1e-6 {
            return 1.0;
        }
        let direction = (dx / dd, dy / dd);
        1.0 + MEMBRANE_LOBES3 * lobes3(direction, self.spin)
            + MEMBRANE_LOBES2 * lobes2(direction, self.counter_spin)
    }
}

/// cos(3θ + φ) for the direction (cos θ, sin θ) and the phase (cos φ, sin φ), by Chebyshev
/// polynomials, so no pixel needs an atan2.
fn lobes3((c, s): (f64, f64), (pc, ps): (f64, f64)) -> f64 {
    (4.0 * c * c * c - 3.0 * c) * pc - (3.0 * s - 4.0 * s * s * s) * ps
}

/// cos(2θ + φ), like [`lobes3`].
fn lobes2((c, s): (f64, f64), (pc, ps): (f64, f64)) -> f64 {
    (c * c - s * s) * pc - 2.0 * c * s * ps
}

impl Cell {
    /// The cell at loop time `t`: drifted, breathing, its membrane turned.
    fn live(&self, t: f64) -> Live {
        let (m, home) = (&self.motion, self.home);
        let (spin, counter_spin) = (TAU * (t + m.spin), TAU * (m.counter_spin - t));
        Live {
            x: home.x + DRIFT * (TAU * (m.drift_turns[0] * t + m.drift_x)).sin(),
            y: home.y + DRIFT * (TAU * (m.drift_turns[1] * t + m.drift_y)).cos(),
            r: home.r * (1.0 + BREATH * (TAU * (t + m.breath)).sin()),
            spin: (spin.cos(), spin.sin()),
            counter_spin: (counter_spin.cos(), counter_spin.sin()),
        }
    }

    /// The nucleus, in native pixels: a keyline, then shading from its own slope, wobbling out of
    /// step with the membrane. Where a photo will show, the fill is left plain and `photo_at`
    /// records this cell, `index`, for [`Cell::stamp_face`].
    fn nucleus(
        &self,
        now: &Live,
        index: usize,
        px: &mut [Option<Rgb>],
        photo_at: &mut [Option<usize>],
    ) {
        let (cx, cy) = ((now.x / 2.0).round() as i64, (now.y / 2.0).round() as i64);
        let radius = now.r * NUCLEUS / 2.0;
        // Above 0 inside the nucleus, 0 on its wobbling edge.
        let inside = |x: f64, y: f64| {
            let dd = x.hypot(y);
            let direction = if dd > 0.0 {
                (x / dd, y / dd)
            } else {
                (1.0, 0.0)
            };
            let wobble = NUCLEUS_WOBBLE * lobes3(direction, now.counter_spin);
            1.0 - dd / (radius * (1.0 + wobble))
        };
        let photo = matches!(self.face, Face::Photo { .. });
        let reach = (radius * (1.0 + NUCLEUS_WOBBLE)).ceil() as i64 + 2;
        for y in -reach..=reach {
            for x in -reach..=reach {
                let (gx, gy, xf, yf) = (cx + x, cy + y, x as f64, y as f64);
                let on_grid = (0..NATIVE as i64).contains(&gx) && (0..NATIVE as i64).contains(&gy);
                if !on_grid || inside(xf, yf) <= 0.0 {
                    continue;
                }
                let o = gy as usize * NATIVE + gx as usize;
                let around = [
                    inside(xf + 1.0, yf),
                    inside(xf - 1.0, yf),
                    inside(xf, yf + 1.0),
                    inside(xf, yf - 1.0),
                ];
                let edge = around.iter().any(|&v| v <= 0.0);
                if photo && !edge {
                    photo_at[o] = Some(index);
                }
                px[o] = Some(if edge {
                    self.tones[KEYLINE]
                } else if photo {
                    self.tones[MID]
                } else {
                    self.tones[nucleus_shade(around, bayer(gx as usize, gy as usize))]
                });
            }
        }
        if let Face::Monogram(text) = &self.face {
            self.monogram(text, (cx, cy), px);
        }
    }

    /// Up to two letters centred on (`cx`, `cy`) in native pixels, as large as fits the nucleus.
    fn monogram(&self, text: &[usize], (cx, cy): (i64, i64), px: &mut [Option<Rgb>]) {
        let scale = (self.home.r * NUCLEUS / 2.0 * MONOGRAM_FILL / MONOGRAM_HALF_DIAGONAL)
            .floor()
            .max(1.0) as i64;
        let (w, h) = ((6 * text.len() as i64 - 1) * scale, 7 * scale);
        let (x0, y0) = (cx - w / 2, cy - h / 2);
        for (n, &glyph) in text.iter().enumerate() {
            for (row, bits) in FONT[glyph].iter().enumerate() {
                for col in (0..5).filter(|col| bits >> (4 - col) & 1 == 1) {
                    for dy in 0..scale {
                        for dx in 0..scale {
                            let x = x0 + (n as i64 * 6 + col) * scale + dx;
                            let y = y0 + row as i64 * scale + dy;
                            if (0..NATIVE as i64).contains(&x) && (0..NATIVE as i64).contains(&y) {
                                px[y as usize * NATIVE + x as usize] = Some(self.ramp[SHADOW]);
                            }
                        }
                    }
                }
            }
        }
    }

    /// The face at full resolution, centred on the nucleus's centre pixel; a photo only where
    /// `photo_at` holds this cell, `index`.
    fn stamp_face(
        &self,
        now: &Live,
        index: usize,
        photo_at: &[Option<usize>],
        out: &mut [Option<Rgb>],
    ) {
        let Some((w, h)) = self.face.size() else {
            return;
        };
        let (cx, cy) = (
            2 * (now.x / 2.0).round() as i64 + 1,
            2 * (now.y / 2.0).round() as i64 + 1,
        );
        let photo = matches!(self.face, Face::Photo { .. });
        let (x0, y0) = (cx - w as i64 / 2, cy - h as i64 / 2);
        for y in 0..h {
            for x in 0..w {
                let (gx, gy) = (x0 + x as i64, y0 + y as i64);
                if !(0..SIDE as i64).contains(&gx) || !(0..SIDE as i64).contains(&gy) {
                    continue;
                }
                let (gx, gy) = (gx as usize, gy as usize);
                if photo && photo_at[(gy / 2) * NATIVE + gx / 2] != Some(index) {
                    continue;
                }
                if let Some(c) = self.face.at(x, y) {
                    out[gy * SIDE + gx] = Some(c);
                }
            }
        }
    }
}

/// The tone of a nucleus pixel from the nucleus's slope round it (`around`: right, left, below,
/// above), lit from the top-left and dithered: shadow, fill or light.
fn nucleus_shade(around: [f64; 4], dither: f64) -> usize {
    let (dx, dy) = (around[0] - around[1], around[2] - around[3]);
    let slope = dx.hypot(dy).max(1e-9);
    let lit = (0.6 * dx + 0.7 * dy) / slope * (slope * 12.0).min(1.0) + (dither - 0.5) * 0.8;
    if lit > 0.45 {
        LIGHT
    } else if lit < -0.45 {
        SHADOW
    } else {
        MID
    }
}

/// The direction of the light, from the top-left and in front, and the half-vector between it and
/// the viewer, both normalised; and how tight the specular highlight is.
const LIGHT_DIRECTION: [f64; 3] = [-0.52, -0.62, 0.59];
const HALF_VECTOR: [f64; 3] = [-0.29, -0.35, 0.89];
const SHININESS: i32 = 60;

/// (diffuse, specular) light at native pixel `o` of the dome `height`.
fn light(height: &[f64], o: usize) -> (f64, f64) {
    let at = |i: Option<usize>| i.and_then(|i| height.get(i)).copied().unwrap_or(0.0);
    let gx = (at(Some(o + 1)) - at(o.checked_sub(1))) / 2.0;
    let gy = (at(Some(o + NATIVE)) - at(o.checked_sub(NATIVE))) / 2.0;
    let len = (gx * gx + gy * gy + 1.0).sqrt();
    let normal = [-gx / len, -gy / len, 1.0 / len];
    let dot = |v: [f64; 3]| v[0] * normal[0] + v[1] * normal[1] + v[2] * normal[2];
    (
        dot(LIGHT_DIRECTION).max(0.0),
        dot(HALF_VECTOR).max(0.0).powi(SHININESS),
    )
}

/// Greedy front packing: the biggest cell at the centre, each next one at the spot tangent to two
/// placed cells that is closest to the centre without overlap; then the whole colony is fitted to
/// the canvas, inside `MARGIN`.
///
/// Note: the candidate scan is cubic in the number of cells, which is fine for `MAX_CELLS`.
fn pack(radii: &[f64]) -> Vec<Circle> {
    let mut order: Vec<usize> = (0..radii.len()).collect();
    order.sort_by(|&a, &b| radii[b].total_cmp(&radii[a]));
    let mut centres: Vec<Option<(f64, f64)>> = vec![None; radii.len()];
    for (n, &i) in order.iter().enumerate() {
        let placed = &order[..n];
        let mut best = match n {
            0 => Some((0.0, 0.0)),
            1 => Some((radii[placed[0]] + radii[i], 0.0)),
            _ => None,
        };
        for (ai, &a) in placed.iter().enumerate() {
            for &b in &placed[ai + 1..] {
                let ((ax, ay), (bx, by)) =
                    (centres[a].expect("placed"), centres[b].expect("placed"));
                let (ra, rb) = (radii[a] + radii[i], radii[b] + radii[i]);
                let (dx, dy) = (bx - ax, by - ay);
                let d = dx.hypot(dy);
                if d > ra + rb || d < (ra - rb).abs() {
                    continue;
                }
                // The two points at distance ra from a and rb from b.
                let along = (ra * ra - rb * rb + d * d) / (2.0 * d);
                let across = (ra * ra - along * along).max(0.0).sqrt();
                for side in [1.0, -1.0] {
                    let (x, y) = (
                        ax + (dx * along - side * dy * across) / d,
                        ay + (dy * along + side * dx * across) / d,
                    );
                    let free = placed.iter().all(|&j| {
                        centres[j].is_none_or(|(jx, jy)| {
                            (jx - x).hypot(jy - y) >= radii[i] + radii[j] - 1e-6
                        })
                    });
                    if free && best.is_none_or(|(bx, by)| x.hypot(y) < bx.hypot(by)) {
                        best = Some((x, y));
                    }
                }
            }
        }
        centres[i] = Some(best.expect("two tangent circles always leave a free spot"));
    }
    let centres: Vec<(f64, f64)> = centres.into_iter().flatten().collect();
    let (mut x0, mut y0, mut x1, mut y1) = (
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    for (&(x, y), r) in centres.iter().zip(radii) {
        (x0, y0, x1, y1) = (x0.min(x - r), y0.min(y - r), x1.max(x + r), y1.max(y + r));
    }
    let side = SIDE as f64;
    let scale = ((side - 2.0 * MARGIN) / (x1 - x0).max(y1 - y0)).min(1.0);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    centres
        .iter()
        .zip(radii)
        .map(|(&(x, y), r)| Circle {
            x: side / 2.0 + (x - cx) * scale,
            y: side / 2.0 + (y - cy) * scale,
            r: r * scale,
        })
        .collect()
}

/// Deterministic randomness: mulberry32, seeded from the owner, so a cell keeps its motion every
/// day.
struct Rng(u32);

impl Rng {
    /// The next number, from 0 up to but not including 1.
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6D2B79F5);
        let s = self.0;
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        (t ^ (t >> 14)) as f64 / 4294967296.0
    }
}

/// The first two letters or digits of a login, as glyph indices into [`FONT`].
fn letters(owner: &str) -> Vec<usize> {
    owner
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(2)
        .map(|c| match c.to_ascii_uppercase() {
            d @ '0'..='9' => 26 + (d as u8 - b'0') as usize,
            l => (l as u8 - b'A') as usize,
        })
        .collect()
}

/// A 5×7 pixel font, A–Z then 0–9; each row's five low bits, leftmost first.
const FONT: [[u8; 7]; 36] = [
    [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
    [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
    [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
    [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
    [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
    [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
    [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
    [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
    [0x11, 0x11, 0x19, 0x15, 0x13, 0x11, 0x11],
    [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
    [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
    [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
    [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
    [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
    [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
    [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
    [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
    [0x11, 0x11, 0x11, 0x0A, 0x04, 0x04, 0x04],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
    [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
    [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
    [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
    [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
    [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
    [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
    [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
    [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
    [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
    [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
];

/// Encodes the loop as an animated GIF that repeats forever. Each frame stores only the box around
/// its drawn pixels, with an exact palette of its colours, and clears before the next; the delays
/// step through a rounded running total, so the loop lasts exactly FRAMES / FPS seconds. The same
/// colony always gives the same bytes.
pub fn encode(colony: &Colony) -> Result<Vec<u8>, RenderError> {
    let mut encoder = gif::Encoder::new(Vec::new(), SIDE as u16, SIDE as u16, &[])?;
    encoder.set_repeat(gif::Repeat::Infinite)?;
    // Centiseconds from the start of the loop to the start of frame `f`.
    let elapsed = |f: usize| ((f * 200 + FPS) / (2 * FPS)) as u16;
    for f in 0..FRAMES {
        let px = colony.frame(f as f64 / FRAMES as f64);
        let [left, top, width, height] = drawn_box(&px);
        let mut index = HashMap::<Rgb, u8>::new();
        // Index 0 is the transparent colour; its RGB is never shown.
        let mut palette = vec![0u8; 3];
        let mut buffer = Vec::with_capacity(width * height);
        for y in top..top + height {
            for &p in &px[y * SIDE + left..y * SIDE + left + width] {
                let Some(c) = p else {
                    buffer.push(0);
                    continue;
                };
                let i = match index.get(&c) {
                    Some(&i) => i,
                    None if index.len() == GIF_COLOURS => return Err(RenderError::FrameColours(f)),
                    None => {
                        let i = index.len() as u8 + 1;
                        index.insert(c, i);
                        palette.extend_from_slice(&c);
                        i
                    }
                };
                buffer.push(i);
            }
        }
        encoder.write_frame(&gif::Frame {
            delay: elapsed(f + 1) - elapsed(f),
            dispose: gif::DisposalMethod::Background,
            transparent: Some(0),
            left: left as u16,
            top: top as u16,
            width: width as u16,
            height: height as u16,
            palette: Some(palette),
            buffer: Cow::Owned(buffer),
            ..gif::Frame::default()
        })?;
    }
    Ok(encoder.into_inner()?)
}

/// The box [left, top, width, height] round a frame's drawn pixels; one pixel if there are none,
/// since a GIF frame cannot be empty.
fn drawn_box(px: &[Option<Rgb>]) -> [usize; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (SIDE, SIDE, 0, 0);
    for (o, _) in px.iter().enumerate().filter(|(_, p)| p.is_some()) {
        let (x, y) = (o % SIDE, o / SIDE);
        (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
    }
    if x0 > x1 {
        [0, 0, 1, 1]
    } else {
        [x0, y0, x1 + 1 - x0, y1 + 1 - y0]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    fn disc(c: [u8; 3], bar: bool) -> RgbaImage {
        RgbaImage::from_fn(160, 160, |x, y| {
            let inside = (x as i32 - 80).pow(2) + (y as i32 - 80).pow(2) < 70 * 70;
            let on_bar = bar && (40..120).contains(&x) && (70..90).contains(&y);
            Rgba(match (inside, on_bar) {
                (true, true) => [255, 255, 255, 255],
                (true, false) => [c[0], c[1], c[2], 255],
                _ => [0, 0, 0, 0],
            })
        })
    }

    fn member(owner: &str, count: u32, logo: Option<(RgbaImage, Source)>) -> Member {
        Member {
            owner: owner.into(),
            count,
            logo,
        }
    }

    fn demo() -> Colony {
        let photo = RgbaImage::from_fn(96, 96, |x, y| {
            Rgba([(x * 2) as u8, (y * 2) as u8, 128, 255])
        });
        Colony::new(vec![
            member(
                "atena",
                111,
                Some((disc([230, 60, 60], true), Source::Site)),
            ),
            member(
                "syna",
                38,
                Some((disc([40, 120, 230], false), Source::Site)),
            ),
            member("karp", 4, Some((photo, Source::Avatar))),
            member("elisa", 1, None),
        ])
        .expect("a small colony fits")
    }

    #[test]
    fn the_loop_closes_and_moves() {
        let c = demo();
        let first = c.frame(0.0);
        assert!(
            first == c.frame(1.0),
            "the frame after the last must equal the first"
        );
        assert!(first != c.frame(0.5), "the colony must actually move");
    }

    #[test]
    fn cells_grow_with_contributions_between_the_bounds() {
        let r: Vec<f64> = demo().cells.iter().map(|c| c.home.r).collect();
        assert!(
            r.windows(2).all(|w| w[0] > w[1]),
            "more contributions, bigger cell: {r:?}"
        );
        assert!(
            r[0] <= R_MAX && r[3] >= R_MIN * 0.5,
            "sizes stay within bounds: {r:?}"
        );
    }

    #[test]
    fn faces_follow_the_logo_source() {
        let c = demo();
        assert!(matches!(c.cells[0].face, Face::Mark { .. }));
        assert!(matches!(c.cells[2].face, Face::Photo { .. }));
        assert!(matches!(&c.cells[3].face, Face::Monogram(t) if t == &letters("EL")));
    }

    #[test]
    fn the_gif_fits_one_palette_per_frame_and_is_deterministic() {
        let (a, b) = (
            encode(&demo()).expect("encodes"),
            encode(&demo()).expect("encodes"),
        );
        assert!(a.starts_with(b"GIF89a"));
        assert!(a == b, "the same colony gives the same bytes");
    }

    #[test]
    fn a_colony_needs_one_to_sixteen_cells() {
        assert!(matches!(Colony::new(Vec::new()), Err(RenderError::NoCells)));
        let many = (0..=MAX_CELLS as u32)
            .map(|i| member(&format!("o{i}"), i + 1, None))
            .collect();
        assert!(matches!(
            Colony::new(many),
            Err(RenderError::TooManyCells(17))
        ));
    }

    #[test]
    fn a_logo_path_stays_inside_the_snapshot() {
        let dir = Path::new("snapshot");
        assert!(read_logo(dir, "/etc/hosts").is_none());
        assert!(read_logo(dir, "../logos/0.png").is_none());
    }
}
