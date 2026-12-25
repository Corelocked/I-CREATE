use crate::clipboard;
use app_shell::{BRUSHES_EXTENSION, DOCUMENT_EXTENSION, FileCommand, ShellRequest};
use rfd::FileDialog;
use std::fs::File;
use std::path::{Path, PathBuf};
use winit::window::Window;

/// The file that keeps the current picture between runs.
pub struct Session {
    pub path: PathBuf,
    /// Locked for as long as this exists.
    _lock: File,
}

impl Session {
    /// `None` if another instance has it, or if there is no place for it.
    pub fn claim() -> Option<Self> {
        let folder = data_folder()?;
        let claim = || -> std::io::Result<File> {
            std::fs::create_dir_all(&folder)?;
            let lock = File::create(folder.join("session.lock"))?;
            lock.try_lock()?;
            Ok(lock)
        };
        match claim() {
            Ok(_lock) => Some(Self {
                path: folder.join(format!("session.{DOCUMENT_EXTENSION}")),
                _lock,
            }),
            Err(e) => {
                log::warn!("this window will not be saved automatically: {e}");
                None
            }
        }
    }
}

fn data_folder() -> Option<PathBuf> {
    let base = if cfg!(windows) {
        PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
    } else {
        match std::env::var_os("XDG_DATA_HOME") {
            Some(folder) => folder.into(),
            None => PathBuf::from(std::env::var_os("HOME")?).join(".local/share"),
        }
    };
    Some(base.join("I-CREATE"))
}

pub fn brush_folder() -> Option<PathBuf> {
    Some(data_folder()?.join("brushes"))
}

pub fn gallery_folder() -> Option<PathBuf> {
    Some(data_folder()?.join("gallery"))
}

/// Open the system's file manager with this file selected, where that is possible.
pub fn show(path: &Path) {
    #[cfg(windows)]
    let started = {
        use std::os::windows::process::CommandExt;
        // It does not understand the usual way of quoting.
        std::process::Command::new("explorer")
            .raw_arg(format!("/select,\"{}\"", path.display()))
            .spawn()
    };
    #[cfg(not(windows))]
    let started = std::process::Command::new("xdg-open")
        .arg(path.parent().unwrap_or(path))
        .spawn();
    if let Err(e) = started {
        log::error!("could not show {}: {e}", path.display());
    }
}

/// Show a file dialog without blocking the window. `answer` is called from another thread.
pub fn ask(
    window: &Window,
    request: ShellRequest,
    answer: impl FnOnce(FileCommand) + Send + 'static,
) {
    // The window can only be named as the parent from here, its own thread.
    let dialog = FileDialog::new().set_parent(window);
    let documents = |dialog: FileDialog| dialog.add_filter("iCreate", &[DOCUMENT_EXTENSION]);
    let choose: Box<dyn FnOnce() -> Option<FileCommand> + Send> = match request {
        // Computers have a keyboard, and files can be written anywhere.
        ShellRequest::Quit
        | ShellRequest::RenewSurface
        | ShellRequest::Keyboard(_)
        | ShellRequest::KeyboardLines(_)
        | ShellRequest::HandOver(_)
        | ShellRequest::CopyFile(_)
        | ShellRequest::Share(_) => return,
        ShellRequest::Copy(clipping) => {
            clipboard::later(move || answer(FileCommand::Copied(clipboard::copy(&clipping))));
            return;
        }
        ShellRequest::Paste => {
            clipboard::later(move || answer(FileCommand::Pasted(clipboard::paste())));
            return;
        }
        ShellRequest::ShowFile(path) => {
            show(&path);
            return;
        }
        ShellRequest::ChooseFileToOpen => {
            let kinds = [DOCUMENT_EXTENSION, "psd", "psb"];
            let dialog = dialog
                .add_filter("iCreate, Photoshop", &kinds)
                .add_filter("All files", &["*"]);
            Box::new(|| dialog.pick_file().map(FileCommand::Open))
        }
        ShellRequest::ChooseFileToSave(name) => {
            let dialog = documents(dialog).set_file_name(format!("{name}.{DOCUMENT_EXTENSION}"));
            Box::new(|| choose_name(dialog, DOCUMENT_EXTENSION).map(FileCommand::SaveAs))
        }
        ShellRequest::ChooseFileToExport(name) => {
            let dialog = dialog
                .add_filter("PNG", &["png"])
                .set_file_name(format!("{name}.png"));
            Box::new(|| choose_name(dialog, "png").map(FileCommand::Export))
        }
        ShellRequest::ChooseFileToExportPhotoshop(name) => {
            let dialog = dialog
                .add_filter("Photoshop", &["psd"])
                .set_file_name(format!("{name}.psd"));
            Box::new(|| choose_name(dialog, "psd").map(FileCommand::ExportPhotoshop))
        }
        ShellRequest::ChooseFileToSaveVideo(name) => {
            let dialog = dialog
                .add_filter("Video", &["mp4"])
                .set_file_name(format!("{name}.mp4"));
            Box::new(|| choose_name(dialog, "mp4").map(FileCommand::SaveVideo))
        }
        ShellRequest::ChooseFilesToImport => {
            let kinds = [
                BRUSHES_EXTENSION,
                "abr",
                "brush",
                "brushset",
                "ipcfg",
                "png",
                "jpg",
                "jpeg",
                "psd",
                "psb",
            ];
            let dialog = dialog
                .add_filter("Brushes, backups, pictures", &kinds)
                .add_filter("All files", &["*"]);
            Box::new(|| dialog.pick_files().map(FileCommand::Import))
        }
        ShellRequest::ChoosePicturesWithCodes => {
            let dialog = dialog.add_filter("Pictures with QR codes", &["png", "jpg", "jpeg"]);
            Box::new(|| dialog.pick_files().map(FileCommand::ImportCodes))
        }
        ShellRequest::ChooseFileToExportBrush(name) => {
            let dialog = dialog
                .add_filter("Brushes", &[BRUSHES_EXTENSION])
                .set_file_name(format!("{name}.{BRUSHES_EXTENSION}"));
            Box::new(|| choose_name(dialog, BRUSHES_EXTENSION).map(FileCommand::ExportBrush))
        }
        ShellRequest::ChooseTip => {
            let dialog = dialog.add_filter("Pictures", &["png", "jpg", "jpeg"]);
            Box::new(|| dialog.pick_file().map(FileCommand::SetTip))
        }
        ShellRequest::ChoosePicture => {
            let dialog = dialog
                .add_filter("Pictures", &["png", "jpg", "jpeg", "jfif", "webp"])
                .add_filter("All files", &["*"]);
            Box::new(|| dialog.pick_file().map(FileCommand::AddPicture))
        }
        ShellRequest::ChooseReference => {
            let dialog = dialog
                .add_filter("Pictures", &["png", "jpg", "jpeg", "jfif", "webp"])
                .add_filter("All files", &["*"]);
            Box::new(|| dialog.pick_file().map(FileCommand::SetReference))
        }
        ShellRequest::ChooseFonts => {
            let dialog = dialog
                .add_filter("Fonts", &["ttf", "otf", "ttc", "otc", "zip"])
                .add_filter("All files", &["*"]);
            Box::new(|| dialog.pick_files().map(FileCommand::ImportFonts))
        }
    };
    let shown = std::thread::Builder::new()
        .name("file dialog".into())
        .spawn(move || answer(choose().unwrap_or(FileCommand::Cancelled)));
    if let Err(e) = shown {
        log::error!("could not show a file dialog: {e}");
    }
}

/// Outside of Windows, dialogs return names just as they were typed.
fn choose_name(mut dialog: FileDialog, extension: &str) -> Option<PathBuf> {
    loop {
        let typed = dialog.clone().save_file()?;
        let path = with_extension(&typed, extension);
        if path == typed || !path.exists() {
            return Some(path);
        }
        // The dialog only asked about replacing the file with the shorter name.
        if let Some(name) = path.file_name() {
            dialog = dialog.set_file_name(name.to_string_lossy());
        }
        if let Some(folder) = path.parent() {
            dialog = dialog.set_directory(folder);
        }
    }
}

/// Add the extension if it is missing, but keep any other one: "v1.2" is just a name.
fn with_extension(path: &Path, extension: &str) -> PathBuf {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case(extension))
    {
        return path.into();
    }
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_extensions_are_added() {
        for (typed, expected) in [
            ("a/b", "a/b.png"),
            ("a/v1.2", "a/v1.2.png"),
            ("a/b.PNG", "a/b.PNG"),
        ] {
            assert_eq!(with_extension(Path::new(typed), "png"), Path::new(expected));
        }
    }
}
