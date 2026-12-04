use std::fmt;

use serde::{Deserialize, Serialize};

use super::{Message, MessageDraft, RestClient, RestError, Route, check_identity, decode_body};
use crate::{AttachmentId, ChannelId};

const MAX_FILES: usize = 10;
const MAX_UPLOAD_REQUEST: usize = 25 * 1024 * 1024;

/// An attachment returned by Discord. Debug output omits the signed download URL.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[non_exhaustive]
pub struct MessageAttachment {
    pub id: AttachmentId,
    pub filename: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub description: Option<String>,
    url: String,
}

impl MessageAttachment {
    /// Returns Discord's current download URL. It can expire.
    pub fn url(&self) -> &str {
        &self.url
    }
}

impl fmt::Debug for MessageAttachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MessageAttachment")
            .field("id", &self.id)
            .field("filename", &self.filename)
            .field("size", &self.size)
            .finish_non_exhaustive()
    }
}

/// Bytes and metadata supplied by the caller for one Discord attachment.
pub struct AttachmentUpload<'a> {
    filename: &'a str,
    bytes: &'a [u8],
    description: Option<&'a str>,
}

impl<'a> AttachmentUpload<'a> {
    pub fn new(filename: &'a str, bytes: &'a [u8]) -> Result<Self, RestError> {
        if filename.is_empty()
            || filename.len() > 255
            || filename == "."
            || filename == ".."
            || filename
                .chars()
                .any(|character| character.is_control() || matches!(character, '/' | '\\' | '"'))
            || bytes.len() > MAX_UPLOAD_REQUEST
        {
            return Err(RestError::InvalidAttachment);
        }
        Ok(Self {
            filename,
            bytes,
            description: None,
        })
    }

    pub fn with_description(mut self, description: &'a str) -> Result<Self, RestError> {
        if description.chars().count() > 1024 {
            return Err(RestError::InvalidAttachment);
        }
        self.description = Some(description);
        Ok(self)
    }
}

impl RestClient {
    /// Sends files with an optional text message. The caller provides the file bytes.
    pub fn send_message_with_attachments(
        &self,
        channel: ChannelId,
        message: Option<&MessageDraft>,
        files: &[AttachmentUpload<'_>],
    ) -> Result<Message, RestError> {
        let (content_type, body) = encode(message, files)?;
        let response: Message = self.execute_content(
            Route::CreateMessage(channel),
            Some(body),
            &content_type,
            |response| decode_body(response.body_mut()),
        )?;
        check_identity(response.channel_id == channel)?;
        if response.attachments.len() != files.len() {
            return Err(RestError::InvalidResponse);
        }
        Ok(response)
    }
}

fn encode(
    message: Option<&MessageDraft>,
    files: &[AttachmentUpload<'_>],
) -> Result<(String, Vec<u8>), RestError> {
    if !(1..=MAX_FILES).contains(&files.len()) {
        return Err(RestError::InvalidAttachment);
    }
    let total_bytes = files.iter().map(|file| file.bytes.len()).sum::<usize>();
    if total_bytes >= MAX_UPLOAD_REQUEST {
        return Err(RestError::InvalidAttachment);
    }

    #[derive(Serialize)]
    struct Payload<'a> {
        #[serde(flatten)]
        message: Option<&'a MessageDraft>,
        attachments: Vec<Metadata<'a>>,
    }

    #[derive(Serialize)]
    struct Metadata<'a> {
        id: usize,
        filename: &'a str,
        #[serde(skip_serializing_if = "Option::is_none")]
        description: Option<&'a str>,
    }

    let boundary = boundary()?;
    let payload = serde_json::to_vec(&Payload {
        message,
        attachments: files
            .iter()
            .enumerate()
            .map(|(id, file)| Metadata {
                id,
                filename: file.filename,
                description: file.description,
            })
            .collect(),
    })
    .map_err(|_| RestError::InvalidAttachment)?;

    let mut body = Vec::with_capacity(total_bytes + payload.len() + 2048);
    body.extend_from_slice(format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n"
    ).as_bytes());
    body.extend_from_slice(&payload);
    for (index, file) in files.iter().enumerate() {
        body.extend_from_slice(format!(
            "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"files[{index}]\"; filename=\"{}\"\r\nContent-Type: application/octet-stream\r\n\r\n",
            file.filename,
        ).as_bytes());
        body.extend_from_slice(file.bytes);
    }
    body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    if body.len() > MAX_UPLOAD_REQUEST {
        return Err(RestError::InvalidAttachment);
    }
    Ok((format!("multipart/form-data; boundary={boundary}"), body))
}

fn boundary() -> Result<String, RestError> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|_| RestError::Transport)?;
    let mut boundary = String::from("talos-");
    for byte in random {
        boundary.push(char::from(HEX[usize::from(byte >> 4)]));
        boundary.push(char::from(HEX[usize::from(byte & 15)]));
    }
    Ok(boundary)
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
        thread,
        time::Duration,
    };

    use serde_json::{Value, json};

    use super::*;
    use crate::{Application, ApplicationId, BotToken};

    #[test]
    fn uploads_payload_json_and_original_bytes_to_the_channel() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}/api/v10", listener.local_addr().unwrap());
        let client = RestClient::with_base(
            &Application::new(ApplicationId::new(42).unwrap()),
            BotToken::new("upload-fixture".into()).unwrap(),
            origin,
        )
        .unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(4)))
                .unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(
                line.trim_end(),
                "POST /api/v10/channels/14/messages HTTP/1.1"
            );
            let mut boundary = String::new();
            let mut length = 0;
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                let (name, value) = line.split_once(':').unwrap();
                if name.eq_ignore_ascii_case("content-type") {
                    boundary = value
                        .trim()
                        .strip_prefix("multipart/form-data; boundary=")
                        .unwrap()
                        .to_owned();
                }
                if name.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let prefix = format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"payload_json\"\r\nContent-Type: application/json\r\n\r\n"
            );
            let suffix = format!(
                "\r\n--{boundary}\r\nContent-Disposition: form-data; name=\"files[0]\"; filename=\"tiny.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n\u{0}\r\n--{boundary}--\r\n"
            );
            // The uploaded part combines UTF-8, NUL, and 0xff bytes.
            let suffix = suffix.as_bytes();
            let part_end = suffix.iter().position(|byte| *byte == 0).unwrap();
            let expected = [
                &suffix[..part_end],
                b"fixture\x00\xff",
                &suffix[part_end + 1..],
            ]
            .concat();
            let payload = body
                .strip_prefix(prefix.as_bytes())
                .unwrap()
                .strip_suffix(expected.as_slice())
                .unwrap();
            assert_eq!(
                serde_json::from_slice::<Value>(payload).unwrap(),
                json!({
                    "content":"fixture","allowed_mentions":{"parse":[]},"attachments":[{"id":0,"filename":"tiny.bin","description":"Fixture bytes"}]
                })
            );
            let result = r#"{"id":"90","channel_id":"14","author":{"id":"4","username":"fixture"},"content":"fixture",
                "attachments":[{"id":"92","filename":"tiny.bin","size":9,"url":"https://cdn.example.invalid/fixture?signature=private-fixture"}]}"#;
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{result}",
                result.len()
            )
            .unwrap();
        });
        let upload = AttachmentUpload::new("tiny.bin", b"fixture\x00\xff")
            .unwrap()
            .with_description("Fixture bytes")
            .unwrap();
        let reply = client
            .send_message_with_attachments(
                ChannelId::new(14).unwrap(),
                Some(&MessageDraft::new("fixture").unwrap()),
                &[upload],
            )
            .unwrap();
        assert_eq!(reply.attachments[0].size, 9);
        assert!(!format!("{reply:?}").contains("private-fixture"));
        server.join().unwrap();
    }

    #[test]
    fn rejects_unsafe_file_names_and_excess_uploads() {
        for name in ["", "..", "../escape", "bad\"header", "bad\r\nheader"] {
            assert!(matches!(
                AttachmentUpload::new(name, b"x"),
                Err(RestError::InvalidAttachment)
            ));
        }
        assert_eq!(encode(None, &[]), Err(RestError::InvalidAttachment));
        let (_, body) = encode(
            None,
            &[AttachmentUpload::new("file.txt", b"example").unwrap()],
        )
        .unwrap();
        assert!(
            body.windows(b"\"attachments\"".len())
                .any(|window| window == b"\"attachments\"")
        );
        let bytes = vec![0; MAX_UPLOAD_REQUEST];
        assert_eq!(
            encode(None, &[AttachmentUpload::new("large.bin", &bytes).unwrap()]),
            Err(RestError::InvalidAttachment)
        );
    }
}
