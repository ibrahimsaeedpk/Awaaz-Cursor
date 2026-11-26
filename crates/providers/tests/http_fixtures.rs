use std::time::Duration;

use awaaz_core_types::context::{AppInfo, CursorPosition, ScreenContext, UiElement};
use awaaz_core_types::guide::GuideMode;
use awaaz_core_types::language::Language;
use awaaz_core_types::target::{MonitorGeometry, Rect};
use awaaz_providers::{
    LlmOptions, LlmProvider, OpenAiCompatibleLlm, OpenAiCompatibleStt, SttOptions, SttProvider,
    WavInput,
};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;

const FIXTURE_KEY: &str = "fixture-key-value";
const MAX_REQUEST_BYTES: usize = 128 * 1024;

struct CapturedRequest {
    start_line: String,
    headers: String,
    body: Vec<u8>,
}

#[tokio::test]
async fn openai_chat_adapter_uses_recorded_fixture_and_safe_context() {
    let (base_url, server) = fixture_server(include_str!("fixtures/openai-chat.json")).await;
    let provider =
        OpenAiCompatibleLlm::new(format!("{base_url}/v1"), Some(FIXTURE_KEY.to_owned()), true)
            .unwrap();

    let guide = provider
        .guide(
            &context(),
            &LlmOptions {
                model: "fixture-model".to_owned(),
            },
        )
        .await
        .unwrap();
    let request = server.await.unwrap();

    assert_eq!(guide.mode, GuideMode::Guide);
    assert_eq!(guide.steps[0].target.element_id.as_deref(), Some("e1"));
    assert_eq!(request.start_line, "POST /v1/chat/completions HTTP/1.1");
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains(&format!("authorization: bearer {FIXTURE_KEY}"))
    );
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    assert_eq!(body["model"], "fixture-model");
    assert_eq!(body["response_format"]["type"], "json_object");
    let user_text = body["messages"][1]["content"][0]["text"].as_str().unwrap();
    assert!(user_text.contains("\"uiList\""));
    assert!(!user_text.contains("<screen_data>"));
}

#[tokio::test]
async fn openai_transcription_adapter_uses_recorded_fixture_and_locked_language() {
    let (base_url, server) =
        fixture_server(include_str!("fixtures/openai-transcription.json")).await;
    let provider =
        OpenAiCompatibleStt::new(format!("{base_url}/v1"), Some(FIXTURE_KEY.to_owned()), true)
            .unwrap();
    let mut wav = vec![0; 44];
    wav[0..4].copy_from_slice(b"RIFF");
    wav[8..12].copy_from_slice(b"WAVE");

    let transcript = provider
        .transcribe(
            &WavInput::new(wav).unwrap(),
            &SttOptions {
                model: "fixture-stt".to_owned(),
                language: Some(Language::English),
            },
        )
        .await
        .unwrap();
    let request = server.await.unwrap();

    assert_eq!(transcript.text, "Where is Start?");
    assert_eq!(transcript.language, Some(Language::English));
    assert_eq!(request.start_line, "POST /v1/audio/transcriptions HTTP/1.1");
    assert!(
        request
            .headers
            .to_ascii_lowercase()
            .contains("content-type: multipart/form-data;")
    );
    let body = String::from_utf8_lossy(&request.body);
    assert!(body.contains("filename=\"audio.wav\""));
    assert!(body.contains("fixture-stt"));
    assert!(body.contains("en"));
}

async fn fixture_server(response_body: &str) -> (String, JoinHandle<CapturedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let response_body = response_body.as_bytes().to_vec();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let request = read_request(&mut stream).await.unwrap();
        write_response(&mut stream, &response_body).await.unwrap();
        request
    });
    (format!("http://{address}"), server)
}

async fn read_request(stream: &mut TcpStream) -> Result<CapturedRequest, String> {
    tokio::time::timeout(Duration::from_secs(5), async {
        let mut bytes = Vec::new();
        let mut buffer = [0_u8; 4096];
        let header_end = loop {
            let read = stream
                .read(&mut buffer)
                .await
                .map_err(|error| error.to_string())?;
            if read == 0 {
                return Err(
                    "The fixture connection closed before the request was complete.".to_owned(),
                );
            }
            bytes.extend_from_slice(&buffer[..read]);
            if bytes.len() > MAX_REQUEST_BYTES {
                return Err("The fixture request exceeded its limit.".to_owned());
            }
            if let Some(position) = bytes.windows(4).position(|window| window == b"\r\n\r\n") {
                break position + 4;
            }
        };
        let header_text = String::from_utf8_lossy(&bytes[..header_end]).into_owned();
        let content_length = header_text
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        if header_end + content_length > MAX_REQUEST_BYTES {
            return Err("The fixture request exceeded its limit.".to_owned());
        }
        while bytes.len() < header_end + content_length {
            let read = stream
                .read(&mut buffer)
                .await
                .map_err(|error| error.to_string())?;
            if read == 0 {
                return Err("The fixture request body was incomplete.".to_owned());
            }
            bytes.extend_from_slice(&buffer[..read]);
        }
        let mut lines = header_text.lines();
        let start_line = lines.next().unwrap_or_default().to_owned();
        let headers = lines.collect::<Vec<_>>().join("\n");
        Ok(CapturedRequest {
            start_line,
            headers,
            body: bytes[header_end..header_end + content_length].to_vec(),
        })
    })
    .await
    .map_err(|_| "The fixture request timed out.".to_owned())?
}

async fn write_response(stream: &mut TcpStream, body: &[u8]) -> Result<(), String> {
    let headers = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(headers.as_bytes())
        .await
        .map_err(|error| error.to_string())?;
    stream
        .write_all(body)
        .await
        .map_err(|error| error.to_string())?;
    stream.flush().await.map_err(|error| error.to_string())
}

fn context() -> ScreenContext {
    ScreenContext {
        session_id: "s_fixture".to_owned(),
        transcript: "Where is Start?".to_owned(),
        user_language: Language::English,
        app: AppInfo {
            process: "explorer.exe".to_owned(),
            window_title: "Desktop".to_owned(),
        },
        cursor: CursorPosition { x: 20, y: 20 },
        monitor: MonitorGeometry {
            left: 0,
            top: 0,
            width: 1920,
            height: 1080,
            scale: 1.0,
        },
        image: None,
        elements: vec![UiElement {
            id: "e1".to_owned(),
            control_type: "Button".to_owned(),
            name: "Start".to_owned(),
            rect: Rect::new(10, 10, 80, 40),
            enabled: true,
            value: None,
            automation_id: None,
            is_password: false,
            focused: false,
            private: false,
        }],
        truncated: false,
        history: vec![],
        secure_input: false,
    }
}
