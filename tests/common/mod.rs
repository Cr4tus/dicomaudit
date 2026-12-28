//! Synthetic DICOM fixture generation shared by unit and integration tests.
//! Everything is generated at test time; nothing here resembles real patient data.
#![allow(dead_code)] // each test binary uses a different subset of these helpers

use std::path::Path;

use dicom_core::{DataElement, PrimitiveValue, VR};
use dicom_dictionary_std::{tags, uids};
use dicom_object::{FileMetaTableBuilder, InMemDicomObject};

/// A smooth, deterministic image made of a few blobs; different seeds give
/// genuinely different structure. Output values are roughly in 0..3.
pub fn blobs(w: usize, h: usize, seed: u32) -> Vec<f32> {
    let mut s = seed.wrapping_mul(2654435761).wrapping_add(12345);
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 17;
        s ^= s << 5;
        (s % 1000) as f32 / 1000.0
    };
    let blobs: Vec<(f32, f32, f32, f32)> = (0..6)
        .map(|_| (next(), next(), 0.05 + next() * 0.15, 0.5 + next()))
        .collect();
    let mut out = Vec::with_capacity(w * h);
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
            let v: f32 = blobs
                .iter()
                .map(|(cx, cy, r, a)| {
                    let d2 = (fx - cx).powi(2) + (fy - cy).powi(2);
                    a * (-d2 / (2.0 * r * r)).exp()
                })
                .sum();
            out.push(v);
        }
    }
    out
}

/// 3x3 box blur, `passes` times.
pub fn blur(src: &[f32], w: usize, h: usize, passes: u32) -> Vec<f32> {
    let mut cur = src.to_vec();
    for _ in 0..passes {
        let mut next = cur.clone();
        for y in 0..h {
            for x in 0..w {
                let mut sum = 0.0;
                let mut n = 0.0;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                        if xx >= 0 && yy >= 0 && (xx as usize) < w && (yy as usize) < h {
                            sum += cur[yy as usize * w + xx as usize];
                            n += 1.0;
                        }
                    }
                }
                next[y * w + x] = sum / n;
            }
        }
        cur = next;
    }
    cur
}

/// Pixel content of a synthetic file.
#[derive(Clone, Debug)]
pub struct Image {
    pub w: usize,
    pub h: usize,
    /// Different seeds give different structures; frame `k` uses `seed + k`.
    pub seed: u32,
    /// 8, 12 or 16.
    pub bits: u16,
    pub frames: u32,
    pub blur_passes: u32,
    /// Mirror left-right first, then rotate clockwise by this many quarter turns.
    pub mirror: bool,
    pub quarter_turns: u32,
}

impl Image {
    pub fn new(seed: u32) -> Self {
        Image {
            w: 64,
            h: 64,
            seed,
            bits: 16,
            frames: 1,
            blur_passes: 0,
            mirror: false,
            quarter_turns: 0,
        }
    }
    pub fn size(mut self, w: usize, h: usize) -> Self {
        self.w = w;
        self.h = h;
        self
    }
    pub fn bits(mut self, bits: u16) -> Self {
        self.bits = bits;
        self
    }
    pub fn frames(mut self, frames: u32) -> Self {
        self.frames = frames;
        self
    }
    pub fn blurred(mut self, passes: u32) -> Self {
        self.blur_passes = passes;
        self
    }
    pub fn mirrored(mut self) -> Self {
        self.mirror = true;
        self
    }
    pub fn rotated(mut self, quarter_turns: u32) -> Self {
        self.quarter_turns = quarter_turns % 4;
        self
    }
    /// Stored width and height, after any rotation.
    pub fn out_dims(&self) -> (usize, usize) {
        if self.quarter_turns % 2 == 1 {
            (self.h, self.w)
        } else {
            (self.w, self.h)
        }
    }
    /// Float samples of one frame, before quantisation.
    pub fn frame_samples(&self, frame: u32) -> Vec<f32> {
        let raw = blobs(self.w, self.h, self.seed + frame);
        let (mut cur, mut w, mut h) =
            (blur(&raw, self.w, self.h, self.blur_passes), self.w, self.h);
        if self.mirror {
            cur = (0..w * h)
                .map(|i| cur[(i / w) * w + (w - 1 - i % w)])
                .collect();
        }
        for _ in 0..self.quarter_turns {
            // Clockwise: the new row y is the old column y, read bottom to top.
            let mut next = Vec::with_capacity(cur.len());
            for y in 0..w {
                for x in 0..h {
                    next.push(cur[(h - 1 - x) * w + y]);
                }
            }
            cur = next;
            std::mem::swap(&mut w, &mut h);
        }
        cur
    }
}

#[derive(Clone, Debug)]
pub struct Spec {
    pub patient_id: Option<String>,
    pub issuer: Option<String>,
    pub study: Option<String>,
    pub series: Option<String>,
    pub frame_of_ref: Option<String>,
    pub modality: Option<String>,
    pub sop: String,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub institution: Option<String>,
    pub station: Option<String>,
    pub image: Option<Image>,
    pub transfer_syntax: &'static str,
    pub burned_in: Option<String>,
    pub instance_number: Option<i32>,
    /// Overrides Rows and Columns (written even without pixel data).
    pub rows_cols: Option<(u16, u16)>,
    /// Written as a DS string, e.g. `0.5\0.5`.
    pub pixel_spacing: Option<String>,
    pub orientation: Option<String>,
}

impl Spec {
    /// A file with a unique SOP UID, derived from `n`, and no other linkage.
    pub fn new(n: u32, image: Option<Image>) -> Self {
        Spec {
            patient_id: None,
            issuer: None,
            study: None,
            series: None,
            frame_of_ref: None,
            modality: None,
            sop: format!("2.25.{n}"),
            manufacturer: None,
            model: None,
            institution: None,
            station: None,
            image,
            transfer_syntax: uids::EXPLICIT_VR_LITTLE_ENDIAN,
            burned_in: None,
            instance_number: None,
            rows_cols: None,
            pixel_spacing: None,
            orientation: None,
        }
    }
    pub fn patient(mut self, id: &str) -> Self {
        self.patient_id = Some(id.to_string());
        self
    }
    pub fn issuer(mut self, id: &str) -> Self {
        self.issuer = Some(id.to_string());
        self
    }
    pub fn study(mut self, uid: &str) -> Self {
        self.study = Some(uid.to_string());
        self
    }
    pub fn series(mut self, uid: &str) -> Self {
        self.series = Some(uid.to_string());
        self
    }
    pub fn frame_of_ref(mut self, uid: &str) -> Self {
        self.frame_of_ref = Some(uid.to_string());
        self
    }
    pub fn modality(mut self, m: &str) -> Self {
        self.modality = Some(m.to_string());
        self
    }
    pub fn sop(mut self, uid: &str) -> Self {
        self.sop = uid.to_string();
        self
    }
    pub fn scanner(mut self, manufacturer: &str, model: &str) -> Self {
        self.manufacturer = Some(manufacturer.to_string());
        self.model = Some(model.to_string());
        self
    }
    pub fn institution(mut self, name: &str) -> Self {
        self.institution = Some(name.to_string());
        self
    }
    pub fn station(mut self, name: &str) -> Self {
        self.station = Some(name.to_string());
        self
    }
    pub fn transfer_syntax(mut self, ts: &'static str) -> Self {
        self.transfer_syntax = ts;
        self
    }
    pub fn burned_in(mut self, v: &str) -> Self {
        self.burned_in = Some(v.to_string());
        self
    }
    pub fn instance_number(mut self, n: i32) -> Self {
        self.instance_number = Some(n);
        self
    }
    pub fn rows_cols(mut self, rows: u16, cols: u16) -> Self {
        self.rows_cols = Some((rows, cols));
        self
    }
    pub fn pixel_spacing(mut self, v: &str) -> Self {
        self.pixel_spacing = Some(v.to_string());
        self
    }
    pub fn orientation(mut self, v: &str) -> Self {
        self.orientation = Some(v.to_string());
        self
    }
}

fn text(tag: dicom_core::Tag, vr: VR, v: &str) -> DataElement<InMemDicomObject> {
    DataElement::new(tag, vr, PrimitiveValue::from(v))
}

fn quantise(v: f32, bits: u16) -> u16 {
    let max = ((1u32 << bits) - 1) as f32;
    (v / 3.0 * max).clamp(0.0, max).round() as u16
}

/// Builds the in-memory object for `spec`.
pub fn build_object(spec: &Spec) -> InMemDicomObject {
    let mut els = vec![
        text(
            tags::SOP_CLASS_UID,
            VR::UI,
            uids::SECONDARY_CAPTURE_IMAGE_STORAGE,
        ),
        text(tags::SOP_INSTANCE_UID, VR::UI, &spec.sop),
    ];
    if let Some(v) = &spec.patient_id {
        els.push(text(tags::PATIENT_ID, VR::LO, v));
    }
    if let Some(v) = &spec.issuer {
        els.push(text(tags::ISSUER_OF_PATIENT_ID, VR::LO, v));
    }
    if let Some(v) = &spec.study {
        els.push(text(tags::STUDY_INSTANCE_UID, VR::UI, v));
    }
    if let Some(v) = &spec.series {
        els.push(text(tags::SERIES_INSTANCE_UID, VR::UI, v));
    }
    if let Some(v) = &spec.frame_of_ref {
        els.push(text(tags::FRAME_OF_REFERENCE_UID, VR::UI, v));
    }
    for (tag, vr, v) in [
        (tags::MANUFACTURER, VR::LO, &spec.manufacturer),
        (tags::MANUFACTURER_MODEL_NAME, VR::LO, &spec.model),
        (tags::INSTITUTION_NAME, VR::LO, &spec.institution),
        (tags::STATION_NAME, VR::SH, &spec.station),
    ] {
        if let Some(v) = v {
            els.push(text(tag, vr, v));
        }
    }
    if let Some(v) = &spec.modality {
        els.push(text(tags::MODALITY, VR::CS, v));
    }
    if let Some(v) = &spec.burned_in {
        els.push(text(tags::BURNED_IN_ANNOTATION, VR::CS, v));
    }
    if let Some(n) = spec.instance_number {
        els.push(text(tags::INSTANCE_NUMBER, VR::IS, &n.to_string()));
    }
    if let Some(v) = &spec.pixel_spacing {
        els.push(text(tags::PIXEL_SPACING, VR::DS, v));
    }
    if let Some(v) = &spec.orientation {
        els.push(text(tags::IMAGE_ORIENTATION_PATIENT, VR::DS, v));
    }
    if let Some((r, c)) = spec.rows_cols {
        els.push(DataElement::new(
            tags::ROWS,
            VR::US,
            PrimitiveValue::from(r),
        ));
        els.push(DataElement::new(
            tags::COLUMNS,
            VR::US,
            PrimitiveValue::from(c),
        ));
    }
    if let Some(img) = &spec.image {
        els.push(text(
            tags::PHOTOMETRIC_INTERPRETATION,
            VR::CS,
            "MONOCHROME2",
        ));
        els.push(DataElement::new(
            tags::SAMPLES_PER_PIXEL,
            VR::US,
            PrimitiveValue::from(1u16),
        ));
        if img.frames > 1 {
            els.push(text(
                tags::NUMBER_OF_FRAMES,
                VR::IS,
                &img.frames.to_string(),
            ));
        }
        if spec.rows_cols.is_none() {
            els.push(DataElement::new(
                tags::ROWS,
                VR::US,
                PrimitiveValue::from(img.out_dims().1 as u16),
            ));
            els.push(DataElement::new(
                tags::COLUMNS,
                VR::US,
                PrimitiveValue::from(img.out_dims().0 as u16),
            ));
        }
        els.push(DataElement::new(
            tags::BITS_ALLOCATED,
            VR::US,
            PrimitiveValue::from(if img.bits == 8 { 8u16 } else { 16 }),
        ));
        els.push(DataElement::new(
            tags::BITS_STORED,
            VR::US,
            PrimitiveValue::from(img.bits),
        ));
        els.push(DataElement::new(
            tags::HIGH_BIT,
            VR::US,
            PrimitiveValue::from(img.bits - 1),
        ));
        els.push(DataElement::new(
            tags::PIXEL_REPRESENTATION,
            VR::US,
            PrimitiveValue::from(0u16),
        ));
        let mut words: Vec<u16> = Vec::new();
        for f in 0..img.frames {
            words.extend(
                img.frame_samples(f)
                    .into_iter()
                    .map(|v| quantise(v, img.bits)),
            );
        }
        if img.bits == 8 {
            let bytes: Vec<u8> = words.iter().map(|w| *w as u8).collect();
            els.push(DataElement::new(
                tags::PIXEL_DATA,
                VR::OB,
                PrimitiveValue::U8(bytes.into()),
            ));
        } else {
            els.push(DataElement::new(
                tags::PIXEL_DATA,
                VR::OW,
                PrimitiveValue::U16(words.into()),
            ));
        }
    }
    InMemDicomObject::from_element_iter(els)
}

/// Writes `spec` to `path`, creating parent directories.
pub fn write_dicom(path: &Path, spec: &Spec) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).expect("create dirs");
    }
    let obj = build_object(spec)
        .with_meta(FileMetaTableBuilder::new().transfer_syntax(spec.transfer_syntax))
        .expect("meta");
    obj.write_to_file(path).expect("write dicom");
}
