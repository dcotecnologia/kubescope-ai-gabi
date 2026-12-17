//! Files the person attaches to a question for the assistant.
//!
//! An image goes to the assistant as an image, if its program takes them. A text
//! file (a log, a manifest) goes into the question as text, after the redaction of
//! tokens and keys. They are sent, not kept: the history holds only the names.

use std::path::Path;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use kubescope_sdk::redact::redact;

/// What the services take for one image.
pub const MAX_IMAGE_BYTES: u64 = 5 * 1024 * 1024;
pub const MAX_TEXT_BYTES: u64 = 200 * 1024;
pub const MAX_ATTACHMENTS: usize = 4;

const IMAGE_TYPES: [(&str, &str); 5] = [
    (".png", "image/png"),
    (".jpg", "image/jpeg"),
    (".jpeg", "image/jpeg"),
    (".gif", "image/gif"),
    (".webp", "image/webp"),
];
const TEXT_TYPES: [&str; 15] = [
    ".txt", ".log", ".yaml", ".yml", ".json", ".md", ".csv", ".conf", ".ini", ".toml", ".xml",
    ".sh", ".py", ".go", ".tf",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Image,
    Text,
}

/// The file cannot be attached; the message says why.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AttachmentError(pub String);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attachment {
    pub name: String,
    pub kind: Kind,
    pub data: Vec<u8>,
    pub media_type: String,
}

impl Attachment {
    /// The content of a text file, redacted.
    pub fn text(&self) -> String {
        redact(&String::from_utf8_lossy(&self.data))
    }

    pub fn base64(&self) -> String {
        STANDARD.encode(&self.data)
    }
}

fn refuse<T>(message: String) -> Result<T, AttachmentError> {
    Err(AttachmentError(message))
}

/// The reason of an I/O error as the system words it, without Rust's suffix.
fn reason(error: &std::io::Error) -> String {
    let text = error.to_string();
    text.split(" (os error").next().unwrap_or(&text).to_string()
}

/// Read a file to attach, checking its kind and size.
pub fn load(path: &Path) -> Result<Attachment, AttachmentError> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let suffix = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy().to_lowercase()))
        .unwrap_or_default();
    let unreadable =
        |e: std::io::Error| AttachmentError(format!("{name} cannot be read: {}", reason(&e)));
    let size = path.metadata().map_err(unreadable)?.len();
    if let Some((_, media)) = IMAGE_TYPES.iter().find(|(s, _)| *s == suffix) {
        if size > MAX_IMAGE_BYTES {
            return refuse(format!(
                "{name} is larger than {} MiB",
                MAX_IMAGE_BYTES / (1024 * 1024)
            ));
        }
        let data = std::fs::read(path).map_err(unreadable)?;
        return Ok(Attachment {
            name,
            kind: Kind::Image,
            data,
            media_type: (*media).to_string(),
        });
    }
    if !TEXT_TYPES.contains(&suffix.as_str()) {
        return refuse(format!("{name} is not an image or a text file"));
    }
    if size > MAX_TEXT_BYTES {
        return refuse(format!(
            "{name} is larger than {} KiB",
            MAX_TEXT_BYTES / 1024
        ));
    }
    let data = std::fs::read(path).map_err(unreadable)?;
    if data.contains(&0) {
        return refuse(format!("{name} is not text"));
    }
    Ok(Attachment {
        name,
        kind: Kind::Text,
        data,
        media_type: "text/plain".into(),
    })
}

/// The text files, to put after the question.
pub fn text_block(attachments: &[Attachment]) -> String {
    attachments
        .iter()
        .filter(|item| item.kind == Kind::Text)
        .map(|item| format!("Attached file {}:\n```\n{}\n```", item.name, item.text()))
        .collect::<Vec<_>>()
        .join("\n\n")
}

pub fn images(attachments: &[Attachment]) -> Vec<&Attachment> {
    attachments
        .iter()
        .filter(|item| item.kind == Kind::Image)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(dir: &Path, name: &str, content: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        path
    }

    #[test]
    fn a_text_file_is_read_and_goes_after_the_question_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let log = load(&file(dir.path(), "app.LOG", b"token=abc123 started")).unwrap();
        assert_eq!(
            (log.kind, log.media_type.as_str()),
            (Kind::Text, "text/plain")
        );
        assert_eq!(log.text(), "token=[redacted] started");
        let note = load(&file(dir.path(), "n.md", b"hello")).unwrap();
        assert_eq!(
            text_block(&[log, note]),
            "Attached file app.LOG:\n```\ntoken=[redacted] started\n```\n\nAttached file n.md:\n```\nhello\n```"
        );
    }

    #[test]
    fn an_image_keeps_its_bytes_and_its_type() {
        let dir = tempfile::tempdir().unwrap();
        let image = load(&file(dir.path(), "shot.JPG", &[1, 2, 3])).unwrap();
        assert_eq!(
            (
                image.kind,
                image.media_type.as_str(),
                image.base64().as_str()
            ),
            (Kind::Image, "image/jpeg", "AQID")
        );
        assert_eq!(images(std::slice::from_ref(&image)).len(), 1);
        assert_eq!(text_block(&[image]), "");
    }

    #[test]
    fn what_cannot_be_attached_says_why() {
        let dir = tempfile::tempdir().unwrap();
        let error =
            |name: &str, content: &[u8]| load(&file(dir.path(), name, content)).unwrap_err().0;
        assert_eq!(error("a.exe", b"x"), "a.exe is not an image or a text file");
        assert_eq!(error("a.txt", b"a\0b"), "a.txt is not text");
        assert_eq!(
            error("big.log", &vec![b'x'; 200 * 1024 + 1]),
            "big.log is larger than 200 KiB"
        );
        assert_eq!(
            error("big.png", &vec![0; 5 * 1024 * 1024 + 1]),
            "big.png is larger than 5 MiB"
        );
        assert_eq!(
            load(&dir.path().join("none.txt")).unwrap_err().0,
            "none.txt cannot be read: No such file or directory"
        );
    }
}
