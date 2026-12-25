//! Dataset generators for manual runs and benchmarks. Ignored by default:
//!
//! ```text
//! DICOMAUDIT_GEN_DIR=/tmp/demo cargo test --test generate demo -- --ignored
//! DICOMAUDIT_GEN_DIR=/tmp/big DICOMAUDIT_GEN_FILES=20000 cargo test --release --test generate bulk -- --ignored
//! ```

mod common;

use std::path::PathBuf;

use common::{Image, Spec, write_dicom};

fn out_dir() -> PathBuf {
    PathBuf::from(std::env::var("DICOMAUDIT_GEN_DIR").expect("set DICOMAUDIT_GEN_DIR"))
}

/// Small dataset with one planted leak of each kind.
#[test]
#[ignore = "manual: writes a dataset to DICOMAUDIT_GEN_DIR"]
fn demo() {
    let root = out_dir();
    let spec = |n: u32, seed: u32| {
        Spec::new(n, Some(Image::new(seed)))
            .patient(&format!("PAT-{n}"))
            .study(&format!("2.25.9{n}"))
            .series(&format!("2.25.8{n}"))
    };
    write_dicom(&root.join("train/img01.dcm"), &spec(1, 1));
    write_dicom(&root.join("val/img01_copy.dcm"), &spec(2, 1));
    write_dicom(
        &root.join("train/img02.dcm"),
        &spec(3, 2)
            .patient("ANNA")
            .clone_image(Image::new(2).size(128, 128)),
    );
    write_dicom(
        &root.join("test/img02_resized_blurred.dcm"),
        &spec(4, 2).clone_image(Image::new(2).size(96, 96).blurred(2)),
    );
    write_dicom(
        &root.join("train/anna_ct1.dcm"),
        &spec(5, 3).patient("ANNA"),
    );
    write_dicom(&root.join("val/anna_ct2.dcm"), &spec(6, 4).patient("anna "));
    write_dicom(&root.join("train/s1.dcm"), &spec(7, 5).study("1.2.3.4"));
    write_dicom(&root.join("test/s2.dcm"), &spec(8, 6).study("1.2.3.4"));
    write_dicom(&root.join("val/clean.dcm"), &spec(9, 7));
    std::fs::write(root.join("val/broken.dcm"), b"not a dicom file").expect("write");
}

/// `DICOMAUDIT_GEN_FILES` clean files (default 20000) of 64x64 16-bit images.
#[test]
#[ignore = "manual: writes a large dataset to DICOMAUDIT_GEN_DIR"]
fn bulk() {
    let root = out_dir();
    let n: u32 = std::env::var("DICOMAUDIT_GEN_FILES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20_000);
    let splits = ["train", "val", "test"];
    for i in 0..n {
        let spec = Spec::new(i, Some(Image::new(10_000 + i)))
            .patient(&format!("PAT-{i}"))
            .study(&format!("2.25.9{i}"));
        write_dicom(
            &root.join(format!("{}/{i}.dcm", splits[(i % 3) as usize])),
            &spec,
        );
    }
}

trait CloneImage {
    fn clone_image(&self, image: Image) -> Spec;
}
impl CloneImage for Spec {
    fn clone_image(&self, image: Image) -> Spec {
        let mut s = self.clone();
        s.image = Some(image);
        s
    }
}
