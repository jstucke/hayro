use crate::WORKSPACE_PATH;
use crate::harness::runner::{Outcome, Test};
use hayro::hayro_interpret::InterpreterSettings;
use hayro::{RenderSettings, render_pdf};
use hayro_jpeg2000::{DecodeSettings, Image};
use hayro_syntax::metadata::Metadata;
use hayro_syntax::object::{DateTime, Dict, ObjectIdentifier, Stream};
use hayro_syntax::{DecryptionError, LoadPdfError, PasswordKind, Pdf};
use std::sync::Barrier;

fn load_pdf(file: &[u8]) {
    let pdf = Pdf::new(file.to_vec());

    if let Ok(pdf) = pdf {
        let _pixmaps = render_pdf(
            &pdf,
            1.0,
            InterpreterSettings::default(),
            &RenderSettings::default(),
            None,
        );
    }
}

fn load_jbig2(file: &[u8]) {
    if let Ok(file) = hayro_jbig2::File::new(file, &hayro_jbig2::DecodeSettings::default()) {
        for page in file.pages() {
            let _ = page.decode();
        }
    }
}

fn load_jpeg2000(file: &[u8]) {
    use image::ImageDecoder;

    let settings = DecodeSettings::default();
    if let Ok(image) = Image::new(file, &settings) {
        let mut buf = vec![0_u8; image.total_bytes() as usize];
        let _ = image.read_image(&mut buf);
    }
}

pub(crate) fn tests() -> Vec<Test> {
    let dir = WORKSPACE_PATH.join("pdfs/load");
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap_or_else(|err| panic!("couldn't read {}: {err}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    files.sort();

    let files = files.into_iter().filter_map(|path| {
        let loader: fn(&[u8]) = match path.extension()?.to_str()? {
            "pdf" => load_pdf,
            "jb2" => load_jbig2,
            "jp2" => load_jpeg2000,
            _ => return None,
        };
        let stem = path.file_stem()?.to_str()?.replace(['-', '.'], "_");
        let file = path
            .strip_prefix(&*WORKSPACE_PATH)
            .ok()?
            .to_str()?
            .to_string();

        Some(Test::new(
            format!("load::{stem}"),
            vec![file.clone()],
            move || {
                loader(&read(&file));
                Outcome::Passed
            },
        ))
    });

    let units: [(&str, fn()); 10] = [
        ("load::metadata_in_object_stream", metadata_in_object_stream),
        (
            "load::concurrent_object_stream_resolution",
            concurrent_object_stream_resolution,
        ),
        (
            "load::concurrent_xref_repair_does_not_panic",
            concurrent_xref_repair_does_not_panic,
        ),
        (
            "load::concurrent_xref_repair_retries_original_entries",
            concurrent_xref_repair_retries_original_entries,
        ),
        ("load::jbig2_globals_chain", jbig2_globals_chain),
        ("load::encrypted_unknown_cfm", encrypted_unknown_cfm),
        (
            "load::encrypted_no_metadata_encryption",
            encrypted_no_metadata_encryption,
        ),
        ("load::password_kind", password_kind),
        ("load::wrong_password", wrong_password),
        (
            "load::damaged_xref_wrong_password",
            damaged_xref_wrong_password,
        ),
    ];

    files
        .chain(units.map(|(name, run)| Test::unit(name, run)))
        .collect()
}

fn read(path: &str) -> Vec<u8> {
    std::fs::read(WORKSPACE_PATH.join(path)).unwrap()
}

fn metadata_in_object_stream() {
    let file = &read("pdfs/custom/metadata_in_object_stream_encrypted.pdf");
    let pdf = Pdf::new(file.to_vec()).unwrap();

    let expected = Metadata {
        creation_date: Some(DateTime {
            year: 2025,
            month: 10,
            day: 26,
            hour: 16,
            minute: 24,
            second: 17,
            utc_offset_hour: 1,
            utc_offset_minute: 0,
        }),
        modification_date: Some(DateTime {
            year: 2025,
            month: 10,
            day: 26,
            hour: 16,
            minute: 33,
            second: 30,
            utc_offset_hour: 1,
            utc_offset_minute: 0,
        }),
        title: Some(Box::from(b"Encrypted Metadata".as_slice())),
        author: Some(Box::from(b"Max Mustermann".as_slice())),
        subject: None,
        keywords: None,
        creator: Some(Box::from(b"Typst 0.14.0".as_slice())),
        producer: None,
    };

    assert_eq!(pdf.metadata(), &expected);
}

fn concurrent_object_stream_resolution() {
    let data = &read("pdfs/load/concurrent_object_streams.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();
        let barrier = Barrier::new(8);

        std::thread::scope(|scope| {
            for thread in 0..8 {
                let pdf = &pdf;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();

                    for offset in 0..24 {
                        let number = 6 + (thread * 12 + offset) % 24;
                        let value = pdf
                            .xref()
                            .get::<Dict<'_>>(ObjectIdentifier::new(number, 0))
                            .and_then(|dict| dict.get::<u32>(b"V"));
                        assert_eq!(value, Some(100 + number));
                    }
                });
            }
        });
    }
}

fn concurrent_xref_repair_does_not_panic() {
    let data = &read("pdfs/load/concurrent_xref_repair.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();
        let barrier = Barrier::new(8);

        std::thread::scope(|scope| {
            for thread in 0..8 {
                let pdf = &pdf;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();

                    if thread % 2 == 0 {
                        let _ = pdf
                            .xref()
                            .get::<Dict<'_>>(ObjectIdentifier::new(3 + thread, 0));
                    } else {
                        assert!(pdf.xref().get::<Dict<'_>>(pdf.xref().root_id()).is_some());
                    }
                });
            }
        });

        let value = pdf
            .xref()
            .get::<Dict<'_>>(ObjectIdentifier::new(3, 0))
            .and_then(|dict| dict.get::<u32>(b"V"));
        assert_eq!(value, Some(103));
    }
}

fn concurrent_xref_repair_retries_original_entries() {
    let data = &read("pdfs/load/concurrent_xref_repair.pdf");

    for _ in 0..32 {
        let pdf = Pdf::new(data.to_vec()).unwrap();
        let barrier = Barrier::new(8);

        std::thread::scope(|scope| {
            for thread in 0..8 {
                let pdf = &pdf;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();

                    for offset in 0..8 {
                        let number = 3 + (thread + offset) % 8;
                        let value = pdf
                            .xref()
                            .get::<Dict<'_>>(ObjectIdentifier::new(number, 0))
                            .and_then(|dict| dict.get::<u32>(b"V"));
                        assert_eq!(value, Some(100 + number));
                    }
                });
            }
        });
    }
}

fn jbig2_globals_chain() {
    use pdf_writer::{Filter, Name, Pdf as PdfWriter, Rect, Ref};

    let length = 100_000;
    let mut writer = PdfWriter::new();
    writer.catalog(Ref::new(1)).pages(Ref::new(2));
    let page = Ref::new(length + 4);
    writer.pages(Ref::new(2)).kids([page]).count(1);
    writer
        .page(page)
        .parent(Ref::new(2))
        .media_box(Rect::new(0.0, 0.0, 595.0, 842.0));
    for index in 3..length + 3 {
        let mut stream = writer.stream(Ref::new(index), &[]);
        stream.filter(Filter::Jbig2Decode);
        stream
            .decode_parms()
            .pair(Name(b"JBIG2Globals"), Ref::new(index + 1));
    }
    writer.stream(Ref::new(length + 3), &[]);
    let pdf = Pdf::new(writer.finish()).unwrap();

    let stream = pdf
        .xref()
        .get::<Stream<'_>>(ObjectIdentifier::new(3, 0))
        .unwrap();
    let _ = stream.decoded();
}

fn encrypted_unknown_cfm() {
    let file = read("pdfs/custom/encrypted_unknown_cfm.pdf");

    assert!(matches!(
        Pdf::new(file),
        Err(LoadPdfError::Decryption(
            DecryptionError::UnsupportedAlgorithm
        ))
    ));
}

fn encrypted_no_metadata_encryption() {
    let pdf = Pdf::new(read("pdfs/custom/encrypted_no_metadata_encryption.pdf")).unwrap();
    let stream = pdf
        .xref()
        .get::<Stream<'_>>(ObjectIdentifier::new(6, 0))
        .unwrap();

    assert!(stream.decoded().unwrap().starts_with(b"<?xpacket begin="));
}

const OWNER_PASSWORD_FILES: [&str; 4] = [
    "pdfs/custom/owner_password_rc4_40.pdf",
    "pdfs/custom/owner_password_rc4_128.pdf",
    "pdfs/custom/owner_password_aes_128.pdf",
    "pdfs/custom/owner_password_aes_256.pdf",
];

fn password_kind() {
    for file in OWNER_PASSWORD_FILES {
        let data = read(file);
        let kind = |password| {
            Pdf::new_with_password(data.clone(), password)
                .unwrap_or_else(|_| panic!("{file} doesn't open with {password:?}"))
                .password_kind()
        };

        assert_eq!(kind("user"), Some(PasswordKind::User), "{file}");
        assert_eq!(kind("owner"), Some(PasswordKind::Owner), "{file}");
    }

    for file in [
        "pdfs/custom/password_encrypted_rc4_40.pdf",
        "pdfs/custom/password_encrypted_rc4_128.pdf",
        "pdfs/custom/password_encrypted_aes_128.pdf",
        "pdfs/custom/password_encrypted_aes_256.pdf",
    ] {
        let pdf = Pdf::new_with_password(read(file), "testpw").unwrap();
        assert_eq!(pdf.password_kind(), Some(PasswordKind::Owner), "{file}");
    }

    let data = read("pdfs/custom/encrypted_aes_256.pdf");
    let pdf = Pdf::new(data).unwrap();
    assert_eq!(pdf.password_kind(), Some(PasswordKind::Owner));

    let data = read("pdfs/custom/password_wrong_empty_user.pdf");
    let pdf = Pdf::new_with_password(data, "wrong").unwrap();
    assert_eq!(pdf.password_kind(), Some(PasswordKind::User));

    let data = read("pdfs/load/concurrent_object_streams.pdf");
    assert_eq!(Pdf::new(data).unwrap().password_kind(), None);
}

fn wrong_password() {
    for file in OWNER_PASSWORD_FILES {
        for password in ["", "wrong"] {
            assert!(
                matches!(
                    Pdf::new_with_password(read(file), password),
                    Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected))
                ),
                "{file} opens with {password:?}"
            );
        }
    }
}

fn damaged_xref_wrong_password() {
    for file in [
        "pdfs/custom/password_encrypted_rc4_128.pdf",
        "pdfs/custom/password_encrypted_aes_256.pdf",
    ] {
        // Without `startxref`, the xref table has to be rebuilt.
        let mut data = read(file);
        let pos = data.windows(9).rposition(|w| w == b"startxref").unwrap();
        data[pos..pos + 9].fill(b' ');

        for password in ["", "wrong"] {
            assert!(
                matches!(
                    Pdf::new_with_password(data.clone(), password),
                    Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected))
                ),
                "{file} with {password:?}"
            );
        }

        assert!(Pdf::new_with_password(data, "testpw").is_ok(), "{file}");
    }
}
