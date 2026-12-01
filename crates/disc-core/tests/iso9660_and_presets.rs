use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::sync::atomic::AtomicBool;
use disc_core::dvd::{generate_dvd_image_iso, GenerationOptions};
use disc_core::iso9660::IsoLayoutPlan;
use disc_core::params::{DiscParameters, DVD_SECTOR_BYTES};
use disc_core::{DiscFamily, PresetStore, ProjectDocument};

#[test]
fn test_hybrid_iso9660_joliet_generation() {
    let base = std::env::temp_dir().join(format!("dis_test_iso9660_{}", std::process::id()));
    let data_dir = base.join("data");
    let sub_dir = data_dir.join("SubFolder");
    std::fs::create_dir_all(&sub_dir).unwrap();

    let payload_hello = b"Hello DiscImageStudio Hybrid ISO9660+Joliet!";
    std::fs::write(data_dir.join("readme.txt"), payload_hello).unwrap();
    std::fs::write(sub_dir.join("nested.bin"), &[0x42u8; 3000]).unwrap();

    let plan = IsoLayoutPlan::plan(&data_dir, 4096, "MY_HYBRID_DISC", false, 16).unwrap();
    assert_eq!(plan.file_count, 2);
    assert_eq!(plan.directory_count, 2);
    assert!(plan.drawing_start_lba >= plan.data_end_lba_exclusive);
    assert_eq!(plan.drawing_start_lba % 16, 0);

    let iso_out = base.join("hybrid.iso");
    let params = DiscParameters::default_dvd();
    let opts = GenerationOptions {
        max_sectors: Some(512),
        drop_page_cache: false,
        data_directory: Some(data_dir.clone()),
        volume_label: "HYBRID_TEST".into(),
        files_at_outer_ring: false,
        ..Default::default()
    };
    let cancel = AtomicBool::new(false);
    let sidecar = generate_dvd_image_iso(&iso_out, None, 0, 0, &params, &opts, &cancel, |_| {})
        .expect("Hybrid ISO generation succeeded");
    assert!(sidecar.start_lba > 19);
    assert_eq!(sidecar.start_lba % 16, 0);

    // Verify ISO9660 Primary Volume Descriptor at LBA 16, SVD at LBA 17, Terminator at LBA 18
    let mut f = File::open(&iso_out).unwrap();
    let mut sec = [0u8; DVD_SECTOR_BYTES];

    f.seek(SeekFrom::Start(16 * DVD_SECTOR_BYTES as u64)).unwrap();
    f.read_exact(&mut sec).unwrap();
    assert_eq!(sec[0], 1);
    assert_eq!(&sec[1..6], b"CD001");

    f.seek(SeekFrom::Start(17 * DVD_SECTOR_BYTES as u64)).unwrap();
    f.read_exact(&mut sec).unwrap();
    assert_eq!(sec[0], 2);
    assert_eq!(&sec[1..6], b"CD001");
    assert_eq!(&sec[88..91], b"%/E");

    f.seek(SeekFrom::Start(18 * DVD_SECTOR_BYTES as u64)).unwrap();
    f.read_exact(&mut sec).unwrap();
    assert_eq!(sec[0], 255);
    assert_eq!(&sec[1..6], b"CD001");

    // Verify outer-ring layout planning also succeeds
    let outer_plan = IsoLayoutPlan::plan(&data_dir, 4096, "OUTER", true, 16).unwrap();
    assert!(outer_plan.drawing_start_lba < outer_plan.file_data_start_lba);
    assert!(outer_plan.drawing_end_lba_exclusive <= outer_plan.file_data_start_lba);

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn test_presets_and_project_roundtrip() {
    let dir = std::env::temp_dir().join(format!("dis_test_presets_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let store_path = dir.join("user_presets.json");

    let mut store = PresetStore::load_from_path(store_path.clone());
    // Should match the exact inserted disc MID MKM/A02!
    let matched = store
        .suggest_for_media("DVD+RW", Some("MKM/A02"))
        .expect("Matches Verbatim DVD+RW MKM A02");
    assert_eq!(matched.id, "verbatim-dvd-plus-rw-94520-95043");

    let custom = disc_core::DiscPreset::from_params(
        "custom-1",
        "Custom DVD",
        "Test custom preset",
        &DiscParameters::default_dvd(),
    );
    store.save_user_preset(custom).unwrap();
    let reloaded = PresetStore::load_from_path(store_path);
    assert!(reloaded.by_id("custom-1").is_some());

    // Project save/load
    let proj_path = dir.join("test.discproj.json");
    let mut doc = ProjectDocument::new("Тестовый проект", DiscFamily::Dvd);
    doc.parameters.transform.scale = 1.35;
    doc.save(&proj_path).unwrap();
    let loaded = ProjectDocument::load(&proj_path).unwrap();
    assert_eq!(loaded.name, "Тестовый проект");
    assert!((loaded.parameters.transform.scale - 1.35).abs() < 1e-9);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_unique_preset_ids_survive_deletion() {
    let dir = std::env::temp_dir().join(format!("dis_test_preset_ids_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut store = PresetStore::load_from_path(dir.join("user_presets.json"));

    let first_id = store.unique_id_for_name("Мой DVD");
    assert_eq!(first_id, "user-dvd");
    store
        .save_user_preset(disc_core::DiscPreset::from_params(
            &first_id,
            "Мой DVD",
            "",
            &DiscParameters::default_dvd(),
        ))
        .unwrap();
    let second_id = store.unique_id_for_name("Мой DVD");
    assert_ne!(first_id, second_id);
    store
        .save_user_preset(disc_core::DiscPreset::from_params(
            &second_id,
            "Мой DVD (2)",
            "",
            &DiscParameters::default_dvd(),
        ))
        .unwrap();

    // Deleting either entry must never make a later ID collide with the remaining one.
    store.delete_user_preset(&first_id).unwrap();
    let next_id = store.unique_id_for_name("Мой DVD");
    assert_ne!(next_id, second_id);
    assert!(store.by_id(&next_id).is_none());

    let _ = std::fs::remove_dir_all(&dir);
}
