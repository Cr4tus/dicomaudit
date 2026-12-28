//! Reads one DICOM file into a plain [`Record`]. This is the only module that
//! touches `dicom-rs` types.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use dicom_dictionary_std::tags;
use dicom_object::{DefaultDicomObject, OpenFileOptions, Tag};
use dicom_pixeldata::PixelDecoder;

use crate::dataset::DatasetFile;
use crate::pixel::{PixelSig, signature_with};

/// Refuse to decode frames larger than this many pixels (guards memory use on
/// corrupt headers).
const MAX_PIXELS: u64 = 1 << 28;

/// Header values the rules need. Empty values are `None`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Meta {
    pub patient_id: Option<String>,
    pub issuer: Option<String>,
    pub study_uid: Option<String>,
    pub series_uid: Option<String>,
    pub frame_of_reference_uid: Option<String>,
    pub sop_instance_uid: Option<String>,
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub institution: Option<String>,
    pub station: Option<String>,
    pub frames: u32,
    pub modality: Option<String>,
    /// BurnedInAnnotation (0028,0301), trimmed, as stored.
    pub burned_in: Option<String>,
    pub instance_number: Option<i64>,
    pub rows: Option<u32>,
    pub columns: Option<u32>,
    /// PixelSpacing (0028,0030) as text, values joined by `\`. Absent from the
    /// main dataset of multi-frame files, which keep it in functional groups.
    pub pixel_spacing: Option<String>,
    /// ImageOrientationPatient (0020,0037), same format and caveat.
    pub orientation: Option<String>,
}

/// What happened when pixel data was processed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PixelOutcome {
    /// `--no-pixels`.
    NotRequested,
    Hashed(PixelSig),
    /// Could not be decoded or hashed; carries the reason.
    Undecodable(String),
}

// Nearly every record is `Parsed`, so boxing the larger variant would only add an allocation per file.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// Not valid DICOM or truncated; carries the parse error.
    Unreadable(String),
    Parsed {
        meta: Meta,
        pixel: PixelOutcome,
    },
}

/// One audited file after reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub rel: String,
    pub split: String,
    pub status: Status,
}

// `get` rather than `element_opt`: the latter builds an error with a backtrace for
// every absent tag, which dominated the run time on large datasets.
fn get_str(obj: &DefaultDicomObject, tag: Tag) -> Option<String> {
    let el = obj.get(tag)?;
    let s = el.to_str().ok()?;
    let s = s.trim_matches(|c: char| c.is_whitespace() || c == '\0');
    (!s.is_empty()).then(|| s.to_string())
}

fn get_u32(obj: &DefaultDicomObject, tag: Tag) -> Option<u32> {
    obj.get(tag)?.to_int::<u32>().ok()
}

fn get_i64(obj: &DefaultDicomObject, tag: Tag) -> Option<i64> {
    obj.get(tag)?.to_int::<i64>().ok()
}

fn read_meta(obj: &DefaultDicomObject) -> Meta {
    Meta {
        patient_id: get_str(obj, tags::PATIENT_ID),
        issuer: get_str(obj, tags::ISSUER_OF_PATIENT_ID),
        study_uid: get_str(obj, tags::STUDY_INSTANCE_UID),
        series_uid: get_str(obj, tags::SERIES_INSTANCE_UID),
        frame_of_reference_uid: get_str(obj, tags::FRAME_OF_REFERENCE_UID),
        sop_instance_uid: get_str(obj, tags::SOP_INSTANCE_UID),
        manufacturer: get_str(obj, tags::MANUFACTURER),
        model: get_str(obj, tags::MANUFACTURER_MODEL_NAME),
        institution: get_str(obj, tags::INSTITUTION_NAME),
        station: get_str(obj, tags::STATION_NAME),
        frames: get_u32(obj, tags::NUMBER_OF_FRAMES).unwrap_or(1).max(1),
        modality: get_str(obj, tags::MODALITY),
        burned_in: get_str(obj, tags::BURNED_IN_ANNOTATION),
        instance_number: get_i64(obj, tags::INSTANCE_NUMBER),
        rows: get_u32(obj, tags::ROWS),
        columns: get_u32(obj, tags::COLUMNS),
        pixel_spacing: get_str(obj, tags::PIXEL_SPACING),
        orientation: get_str(obj, tags::IMAGE_ORIENTATION_PATIENT),
    }
}

/// Hashes the middle frame (index `(frames - 1) / 2`).
fn hash_pixels(obj: &DefaultDicomObject, frames: u32, orientation: bool) -> PixelOutcome {
    if obj.get(tags::PIXEL_DATA).is_none() {
        return PixelOutcome::Undecodable("no Pixel Data element".into());
    }
    let rows = get_u32(obj, tags::ROWS).unwrap_or(0) as u64;
    let cols = get_u32(obj, tags::COLUMNS).unwrap_or(0) as u64;
    if rows * cols > MAX_PIXELS {
        return PixelOutcome::Undecodable(format!("image too large ({cols}x{rows})"));
    }
    let frame = (frames - 1) / 2;
    let decoded = match obj.decode_pixel_data_frame(frame) {
        Ok(d) => d,
        Err(e) => return PixelOutcome::Undecodable(e.to_string()),
    };
    let (w, h) = (decoded.columns() as usize, decoded.rows() as usize);
    let spp = decoded.samples_per_pixel().max(1) as usize;
    let samples: Vec<f32> = match decoded.to_vec_frame(0) {
        Ok(v) => v,
        Err(e) => return PixelOutcome::Undecodable(e.to_string()),
    };
    // Multi-channel images are averaged to one channel.
    let gray: Vec<f32> = if spp == 1 {
        samples
    } else {
        samples
            .chunks_exact(spp)
            .map(|px| px.iter().sum::<f32>() / spp as f32)
            .collect()
    };
    match signature_with(&gray, w, h, orientation) {
        Ok(sig) => PixelOutcome::Hashed(sig),
        Err(e) => PixelOutcome::Undecodable(e.to_string()),
    }
}

/// Error text with its causes, minus the absolute file path (the report
/// already names the file relative to the dataset root).
fn describe(err: &dyn std::error::Error, path: &Path) -> String {
    let mut parts = vec![err.to_string()];
    let mut source = err.source();
    while let Some(e) = source {
        parts.push(e.to_string());
        source = e.source();
    }
    let text = parts.join(": ");
    let shown = path.display().to_string();
    text.replace(&format!("'{shown}'"), "<file>")
        .replace(&shown, "<file>")
}

fn read_status(path: &Path, pixels: bool, orientation: bool) -> Status {
    let mut options = OpenFileOptions::new();
    if !pixels {
        options = options.read_until(tags::PIXEL_DATA);
    }
    let obj = match options.open_file(path) {
        Ok(o) => o,
        Err(e) => return Status::Unreadable(describe(&e, path)),
    };
    let meta = read_meta(&obj);
    let pixel = if pixels && !is_derived_modality(meta.modality.as_deref()) {
        hash_pixels(&obj, meta.frames, orientation)
    } else {
        PixelOutcome::NotRequested
    };
    Status::Parsed { meta, pixel }
}

/// Modalities that hold derived or non-image objects (segmentations, reports,
/// radiotherapy data). Their pixel data is not a picture to fingerprint, and
/// they carry no scanner of their own.
pub fn is_derived_modality(modality: Option<&str>) -> bool {
    matches!(
        modality.map(|m| m.trim().to_ascii_uppercase()).as_deref(),
        Some("SEG" | "SR" | "PR" | "KO" | "DOC" | "REG" | "RTSTRUCT" | "RTPLAN" | "RTDOSE")
    )
}

/// Reads one file. Never panics: a panic inside the DICOM parser is reported
/// as an unreadable file.
pub fn read_record(file: &DatasetFile, pixels: bool, orientation: bool) -> Record {
    // AssertUnwindSafe: the closure only borrows read-only data and returns an owned value.
    let status = catch_unwind(AssertUnwindSafe(|| {
        read_status(&file.abs, pixels, orientation)
    }))
    .unwrap_or_else(|_| Status::Unreadable("internal error while parsing file".into()));
    Record {
        rel: file.rel.clone(),
        split: file.split.clone(),
        status,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{Image, Spec, write_dicom};
    use crate::pixel::hamming;
    use dicom_dictionary_std::uids;

    fn read(dir: &Path, name: &str, pixels: bool) -> Record {
        read_record(
            &DatasetFile {
                rel: name.into(),
                abs: dir.join(name),
                split: "train".into(),
            },
            pixels,
            false,
        )
    }

    fn parsed(r: &Record) -> (&Meta, &PixelOutcome) {
        match &r.status {
            Status::Parsed { meta, pixel } => (meta, pixel),
            Status::Unreadable(e) => panic!("unreadable: {e}"),
        }
    }

    #[test]
    fn reads_header_fields() {
        let d = tempfile::tempdir().unwrap();
        let spec = Spec::new(1, Some(Image::new(1)))
            .patient("P1")
            .issuer("HOSP")
            .study("1.2.3")
            .series("1.2.3.4")
            .frame_of_ref("1.9");
        write_dicom(&d.path().join("a.dcm"), &spec);
        let r = read(d.path(), "a.dcm", true);
        let (m, p) = parsed(&r);
        assert_eq!(m.patient_id.as_deref(), Some("P1"));
        assert_eq!(m.issuer.as_deref(), Some("HOSP"));
        assert_eq!(m.study_uid.as_deref(), Some("1.2.3"));
        assert_eq!(m.series_uid.as_deref(), Some("1.2.3.4"));
        assert_eq!(m.frame_of_reference_uid.as_deref(), Some("1.9"));
        assert_eq!(m.sop_instance_uid.as_deref(), Some("2.25.1"));
        assert_eq!(m.frames, 1);
        assert!(matches!(p, PixelOutcome::Hashed(_)));
    }

    #[test]
    fn derived_modalities_are_recognised() {
        assert!(is_derived_modality(Some("SEG")));
        assert!(is_derived_modality(Some(" rtstruct ")));
        assert!(!is_derived_modality(Some("CT")));
        assert!(!is_derived_modality(None));
    }

    #[test]
    fn reads_hygiene_fields() {
        let d = tempfile::tempdir().unwrap();
        let spec = Spec::new(1, None)
            .modality("CT")
            .burned_in("YES")
            .instance_number(7)
            .rows_cols(8, 9)
            .pixel_spacing("0.5\\0.25")
            .orientation("1\\0\\0\\0\\1\\0");
        write_dicom(&d.path().join("a.dcm"), &spec);
        let r = read(d.path(), "a.dcm", false);
        let (m, _) = parsed(&r);
        assert_eq!(m.modality.as_deref(), Some("CT"));
        assert_eq!(m.burned_in.as_deref(), Some("YES"));
        assert_eq!(m.instance_number, Some(7));
        assert_eq!((m.rows, m.columns), (Some(8), Some(9)));
        assert_eq!(m.pixel_spacing.as_deref(), Some("0.5\\0.25"));
        assert_eq!(m.orientation.as_deref(), Some("1\\0\\0\\0\\1\\0"));
    }

    #[test]
    fn missing_tags_are_none() {
        let d = tempfile::tempdir().unwrap();
        write_dicom(&d.path().join("a.dcm"), &Spec::new(1, None));
        let r = read(d.path(), "a.dcm", false);
        let (m, p) = parsed(&r);
        assert_eq!(m.patient_id, None);
        assert_eq!(m.study_uid, None);
        assert_eq!(m.modality, None);
        assert_eq!(m.instance_number, None);
        assert_eq!(m.pixel_spacing, None);
        assert_eq!(*p, PixelOutcome::NotRequested);
    }

    #[test]
    fn no_pixel_data_is_undecodable_with_reason() {
        let d = tempfile::tempdir().unwrap();
        write_dicom(&d.path().join("a.dcm"), &Spec::new(1, None));
        let r = read(d.path(), "a.dcm", true);
        match parsed(&r).1 {
            PixelOutcome::Undecodable(why) => assert!(why.contains("Pixel Data")),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn garbage_and_truncated_files_are_unreadable() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join("g.dcm"), b"this is not dicom").unwrap();
        write_dicom(&d.path().join("ok.dcm"), &Spec::new(1, Some(Image::new(1))));
        let bytes = std::fs::read(d.path().join("ok.dcm")).unwrap();
        std::fs::write(d.path().join("t.dcm"), &bytes[..bytes.len() / 2]).unwrap();
        std::fs::write(d.path().join("empty.dcm"), b"").unwrap();
        for name in ["g.dcm", "t.dcm", "empty.dcm"] {
            let r = read(d.path(), name, true);
            let Status::Unreadable(why) = &r.status else {
                panic!("{name} should be unreadable");
            };
            assert!(!why.is_empty());
            assert!(
                !why.contains(d.path().to_str().unwrap()),
                "absolute path leaked: {why}"
            );
        }
    }

    #[test]
    fn bit_depths_hash_to_the_same_signature_region() {
        let d = tempfile::tempdir().unwrap();
        let mut hashes = Vec::new();
        for (i, bits) in [8u16, 12, 16].into_iter().enumerate() {
            let name = format!("{bits}.dcm");
            write_dicom(
                &d.path().join(&name),
                &Spec::new(i as u32, Some(Image::new(4).bits(bits))),
            );
            let r = read(d.path(), &name, true);
            match parsed(&r).1 {
                PixelOutcome::Hashed(s) => hashes.push(s.hash),
                other => panic!("{bits}: {other:?}"),
            }
        }
        assert!(hamming(hashes[0], hashes[1]) <= 4);
        assert!(hamming(hashes[1], hashes[2]) <= 4);
    }

    #[test]
    fn multiframe_hashes_the_middle_frame() {
        let d = tempfile::tempdir().unwrap();
        write_dicom(
            &d.path().join("multi.dcm"),
            &Spec::new(1, Some(Image::new(10).frames(3))),
        );
        // Frame 1 of the multi-frame file uses seed 11.
        write_dicom(
            &d.path().join("single.dcm"),
            &Spec::new(2, Some(Image::new(11))),
        );
        let m = read(d.path(), "multi.dcm", true);
        let s = read(d.path(), "single.dcm", true);
        assert_eq!(parsed(&m).0.frames, 3);
        let (PixelOutcome::Hashed(a), PixelOutcome::Hashed(b)) = (parsed(&m).1, parsed(&s).1)
        else {
            panic!("expected hashes");
        };
        assert_eq!(a.hash, b.hash);
    }

    #[test]
    fn other_uncompressed_transfer_syntaxes_are_readable() {
        let d = tempfile::tempdir().unwrap();
        for (i, ts) in [
            uids::IMPLICIT_VR_LITTLE_ENDIAN,
            uids::EXPLICIT_VR_LITTLE_ENDIAN,
            "1.2.840.10008.1.2.2", // Explicit VR Big Endian (retired, constant deprecated)
        ]
        .into_iter()
        .enumerate()
        {
            let name = format!("{i}.dcm");
            let spec = Spec::new(i as u32, Some(Image::new(5)))
                .patient("X")
                .transfer_syntax(ts);
            write_dicom(&d.path().join(&name), &spec);
            let r = read(d.path(), &name, true);
            let (m, p) = parsed(&r);
            assert_eq!(m.patient_id.as_deref(), Some("X"), "{ts}");
            assert!(matches!(p, PixelOutcome::Hashed(_)), "{ts}: {p:?}");
        }
    }
}
