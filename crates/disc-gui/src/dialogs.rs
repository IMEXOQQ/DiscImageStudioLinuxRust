use std::path::PathBuf;
use std::process::Command;
use crate::i18n::tr;

pub fn pick_image_file() -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Выбрать изображение для записи на диск"))
        .add_filter(tr("Изображения"), &["png", "jpg", "jpeg", "bmp", "webp", "tif", "tiff"])
        .pick_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(
        false,
        false,
        tr("Выбрать изображение"),
        "*.png *.jpg *.jpeg *.bmp *.webp *.tif *.tiff",
        None,
    )
}

pub fn pick_project_open() -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Открыть проект DiscImageStudio"))
        .add_filter(tr("Проект DiscImageStudio"), &["discproj.json", "json"])
        .pick_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(false, false, tr("Открыть проект"), "*.json", None)
}

pub fn pick_project_save(default_name: &str) -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Сохранить проект"))
        .set_file_name(default_name)
        .add_filter(tr("Проект DiscImageStudio"), &["discproj.json", "json"])
        .save_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(true, false, tr("Сохранить проект"), "*.json", Some(default_name))
}

pub fn pick_output_image(default_name: &str, is_cd: bool) -> Option<PathBuf> {
    let ext = if is_cd { "wav" } else { "iso" };
    let label = if is_cd { "CD Audio WAV" } else { tr("DVD / BD ISO образ") };
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Сохранить образ диска"))
        .set_file_name(default_name)
        .add_filter(label, &[ext])
        .save_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(
        true,
        false,
        tr("Сохранить образ диска"),
        if is_cd { "*.wav *.raw" } else { "*.iso" },
        Some(default_name),
    )
}

pub fn pick_burn_file() -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Выбрать файл для записи (.iso / .cue / .wav)"))
        .add_filter(tr("Образы и треки"), &["iso", "cue", "wav", "raw"])
        .pick_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(
        false,
        false,
        tr("Выбрать файл для записи"),
        "*.iso *.cue *.wav *.raw",
        None,
    )
}

pub fn pick_calibration_session_open() -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Загрузить сессию калибровки"))
        .add_filter(tr("JSON калибровки"), &["json"])
        .pick_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(false, false, tr("Загрузить калибровку"), "*.json", None)
}

pub fn pick_calibration_session_save(default_name: &str) -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Сохранить сессию калибровки"))
        .set_file_name(default_name)
        .add_filter(tr("JSON калибровки"), &["json"])
        .save_file()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(true, false, tr("Сохранить калибровку"), "*.json", Some(default_name))
}

pub fn pick_folder() -> Option<PathBuf> {
    if let Some(p) = rfd::FileDialog::new()
        .set_title(tr("Выбрать папку с файлами для гибридного DVD"))
        .pick_folder()
    {
        return Some(p);
    }
    fallback_kdialog_or_zenity(false, true, tr("Выбрать папку с данными"), "", None)
}

fn fallback_kdialog_or_zenity(
    save: bool,
    dir: bool,
    title: &str,
    filter: &str,
    default_name: Option<&str>,
) -> Option<PathBuf> {
    if Command::new("kdialog").arg("--version").output().is_ok() {
        let mut cmd = Command::new("kdialog");
        cmd.arg("--title").arg(title);
        if dir {
            cmd.arg("--getexistingdirectory").arg(".");
        } else if save {
            cmd.arg("--getsavefilename")
                .arg(default_name.unwrap_or("output"))
                .arg(filter);
        } else {
            cmd.arg("--getopenfilename").arg(".").arg(filter);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(PathBuf::from(s));
                }
            }
        }
        return None;
    }

    if Command::new("zenity").arg("--version").output().is_ok() {
        let mut cmd = Command::new("zenity");
        cmd.arg("--file-selection").arg("--title").arg(title);
        if dir {
            cmd.arg("--directory");
        } else if save {
            cmd.arg("--save").arg("--confirm-overwrite");
            if let Some(n) = default_name {
                cmd.arg("--filename").arg(n);
            }
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
                if !s.is_empty() {
                    return Some(PathBuf::from(s));
                }
            }
        }
    }
    None
}
