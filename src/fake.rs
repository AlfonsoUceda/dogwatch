//! Stand-ins for the background programs of OpenCode and Codex, for the tests. What they answer
//! was copied from OpenCode 2.7.0 and Codex 0.180.0, with made-up content.

use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::thread;

/// What was asked, as `POST /api/session` or `turn/start`, with what came along.
type Asked = Arc<Mutex<Vec<(String, Value)>>>;

/// The requests that began with this.
fn those(asked: &Asked, start: &str) -> Vec<Value> {
    let asked = asked.lock().unwrap();
    asked.iter().filter(|(what, _)| what.starts_with(start)).map(|(_, with)| with.clone()).collect()
}

pub struct OpenCode {
    dir: tempfile::TempDir,
    asked: Asked,
}

impl OpenCode {
    /// `answer` gets the method with the path, and the body. `None` is for what is not there.
    pub fn new(answer: impl Fn(&str, &Value) -> Option<Value> + Send + Sync + 'static) -> OpenCode {
        let dir = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        fs::write(dir.path().join("service.json"), json!({"url": url, "password": "made up"}).to_string())
            .unwrap();
        let asked = Asked::default();
        let (log, answer) = (asked.clone(), Arc::new(answer));
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (log, answer) = (log.clone(), answer.clone());
                thread::spawn(move || {
                    let mut reader = BufReader::new(stream);
                    let mut first = String::new();
                    reader.read_line(&mut first).unwrap();
                    let (mut length, mut allowed) = (0, false);
                    loop {
                        let mut line = String::new();
                        reader.read_line(&mut line).unwrap();
                        let line = line.trim_end();
                        if line.is_empty() {
                            break;
                        }
                        let (name, value) = line.split_once(": ").unwrap();
                        match name.to_ascii_lowercase().as_str() {
                            "content-length" => length = value.parse().unwrap(),
                            // opencode:made up
                            "authorization" => allowed = value == "Basic b3BlbmNvZGU6bWFkZSB1cA==",
                            _ => {}
                        }
                    }
                    let mut body = vec![0; length];
                    reader.read_exact(&mut body).unwrap();
                    let body = serde_json::from_slice(&body).unwrap_or_default();
                    let what = first.rsplit_once(' ').unwrap().0.to_string();
                    let said = if allowed { answer(&what, &body) } else { None };
                    log.lock().unwrap().push((what, body));
                    let (code, said) = match said {
                        Some(Value::Null) => ("204 No Content", String::new()),
                        Some(said) => ("200 OK", said.to_string()),
                        None => ("404 Not Found", json!({"message": "not there"}).to_string()),
                    };
                    let head = format!(
                        "HTTP/1.1 {code}\r\nconnection: close\r\ncontent-length: {}\r\n\r\n",
                        said.len()
                    );
                    let _ = reader.get_mut().write_all((head + &said).as_bytes());
                });
            }
        });
        OpenCode { dir, asked }
    }

    pub fn tool(&self) -> crate::opencode::OpenCode {
        crate::opencode::OpenCode {
            program: "/no/such/opencode".into(),
            service: Some(self.dir.path().join("service.json")),
        }
    }

    pub fn asked(&self, start: &str) -> Vec<Value> {
        those(&self.asked, start)
    }
}

pub struct Codex {
    dir: tempfile::TempDir,
    asked: Asked,
}

impl Codex {
    /// `answer` gets the method and its parameters. It returns the result, and what the daemon says
    /// by itself after it.
    pub fn new(answer: impl Fn(&str, &Value) -> (Value, Vec<Value>) + Send + Sync + 'static) -> Codex {
        // The path of a socket has to be short, and the usual folder of macOS is not.
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        let folder = dir.path().join("app-server-control");
        fs::create_dir(&folder).unwrap();
        let listener = UnixListener::bind(folder.join("app-server-control.sock")).unwrap();
        let asked = Asked::default();
        let (log, answer) = (asked.clone(), Arc::new(answer));
        thread::spawn(move || {
            for stream in listener.incoming().map_while(Result::ok) {
                let (log, answer) = (log.clone(), answer.clone());
                thread::spawn(move || {
                    let mut socket = tungstenite::accept(stream).unwrap();
                    while let Ok(message) = socket.read() {
                        let Ok(text) = message.to_text() else { continue };
                        let Ok(said) = serde_json::from_str::<Value>(text) else { continue };
                        let mut out = Vec::new();
                        if let Some(method) = said["method"].as_str() {
                            log.lock().unwrap().push((method.into(), said["params"].clone()));
                            let (result, after) = answer(method, &said["params"]);
                            if !said["id"].is_null() {
                                let key = if result["message"].is_string() { "error" } else { "result" };
                                out.push(json!({"id": said["id"], key: result}));
                            }
                            out.extend(after);
                        } else {
                            log.lock().unwrap().push(("answer".into(), said.clone()));
                            out.push(json!({"method": "serverRequest/resolved",
                                "params": {"threadId": "t1", "requestId": said["id"]}}));
                        }
                        for one in out {
                            if socket.send(tungstenite::Message::text(one.to_string())).is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        Codex { dir, asked }
    }

    pub fn tool(&self) -> crate::codex::Codex {
        crate::codex::Codex::new(PathBuf::from("/no/such/codex"), Some(self.dir.path().into()))
    }

    pub fn asked(&self, start: &str) -> Vec<Value> {
        those(&self.asked, start)
    }
}
