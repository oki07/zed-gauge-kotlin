//! Gauge's older API: `gauge daemon <port>`, which IDEs spoke to before
//! Gauge had a language server, and which still does some things the
//! language server does not, such as extracting a concept
//! ([`crate::extract`]). It listens on the port given, on 127.0.0.1, and
//! answers each request, a protobuf `APIMessage` (`proto/api.proto`) after
//! its length as a varint, with one in the same form.
//!
//! The helper starts one in the project's folder when it needs it, with the
//! same Gauge executable as the language server, and stops it when it has
//! its answer. It starts no runner. It stops by itself when its parent, the
//! helper, is gone.

use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use prost::Message;

use crate::gauge_messages::ApiMessage;
use crate::log::Log;

/// How long the daemon may take to listen once started.
const START_LIMIT: Duration = Duration::from_secs(10);

/// How long it may take to answer a request: it reads the project's
/// specifications and concepts for one.
const ANSWER_LIMIT: Duration = Duration::from_secs(60);

const CONNECT_POLL: Duration = Duration::from_millis(20);

/// A running `gauge daemon <port>`, stopped when dropped.
pub struct Api {
    child: Child,
    connection: Connection,
    port: u16,
    log: Log,
}

impl Api {
    /// Starts `gauge` (`None`: `gauge` on PATH) as the older API's daemon in
    /// `project`, and connects to it.
    pub fn start(gauge: Option<&Path>, project: &Path, log: &Log) -> Result<Api, String> {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .and_then(|listener| listener.local_addr())
            .map_err(|error| format!("no port was free for Gauge: {error}"))?
            .port();
        let gauge = gauge.unwrap_or(Path::new("gauge"));
        // Its output is not the helper's: the helper's own is the editor's.
        let mut child = Command::new(gauge)
            .args(["daemon", &port.to_string()])
            .current_dir(project)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|error| format!("{} could not be started: {error}", gauge.display()))?;
        log.line(&format!("started gauge daemon {port}, pid {}", child.id()));
        let started = Instant::now();
        let stream = loop {
            match TcpStream::connect((Ipv4Addr::LOCALHOST, port)) {
                Ok(stream) => break stream,
                Err(error) => {
                    if let Ok(Some(status)) = child.try_wait() {
                        return Err(format!("gauge daemon {port} stopped: {status}"));
                    }
                    if started.elapsed() > START_LIMIT {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err(format!(
                            "gauge daemon {port} did not listen within {} s: {error}",
                            START_LIMIT.as_secs()
                        ));
                    }
                    thread::sleep(CONNECT_POLL);
                }
            }
        };
        match Connection::new(stream) {
            Ok(connection) => Ok(Api {
                child,
                connection,
                port,
                log: log.clone(),
            }),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error.to_string())
            }
        }
    }
}

/// Gauge's older API, asked.
pub trait Ask {
    /// Gauge's answer to `request`, or why there is none.
    fn ask(&mut self, request: ApiMessage) -> Result<ApiMessage, String>;
}

impl Ask for Api {
    fn ask(&mut self, request: ApiMessage) -> Result<ApiMessage, String> {
        let asked = Instant::now();
        let kind = request.message_type().as_str_name();
        let answer = self.connection.ask(request);
        let took = asked.elapsed().as_millis();
        match &answer {
            Ok(_) => self.log.line(&format!(
                "gauge daemon {}: {kind} answered in {took} ms",
                self.port
            )),
            Err(error) => self.log.line(&format!(
                "gauge daemon {}: {kind} not answered after {took} ms: {error}",
                self.port
            )),
        }
        answer.map_err(|error| format!("Gauge did not answer: {error}"))
    }
}

impl Drop for Api {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.log
            .line(&format!("stopped gauge daemon {}", self.port));
    }
}

/// A connection to the older API's daemon.
struct Connection {
    stream: TcpStream,
    next_id: i64,
}

impl Connection {
    fn new(stream: TcpStream) -> io::Result<Connection> {
        stream.set_read_timeout(Some(ANSWER_LIMIT))?;
        stream.set_write_timeout(Some(ANSWER_LIMIT))?;
        Ok(Connection { stream, next_id: 1 })
    }

    /// Sends `request` under a new id and reads the answer.
    fn ask(&mut self, mut request: ApiMessage) -> io::Result<ApiMessage> {
        request.message_id = self.next_id;
        self.next_id += 1;
        self.stream
            .write_all(&request.encode_length_delimited_to_vec())?;
        let length = read_varint(&mut self.stream)?;
        let length = usize::try_from(length)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "an answer too long"))?;
        let mut body = vec![0; length];
        self.stream.read_exact(&mut body)?;
        ApiMessage::decode(body.as_slice())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }
}

/// Reads a protobuf varint, one byte at a time.
fn read_varint(input: &mut impl Read) -> io::Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let mut byte = [0u8];
        input.read_exact(&mut byte)?;
        value |= u64::from(byte[0] & 0x7f) << shift;
        if byte[0] & 0x80 == 0 {
            return Ok(value);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "a length longer than a varint",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gauge_messages::api_message::ApiMessageType;
    use crate::gauge_messages::{GetAllConceptsRequest, GetAllConceptsResponse};

    #[test]
    fn a_request_and_its_answer_go_as_protobuf_after_their_length() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let length = read_varint(&mut stream).unwrap();
            let mut body = vec![0; length as usize];
            stream.read_exact(&mut body).unwrap();
            let request = ApiMessage::decode(body.as_slice()).unwrap();
            let answer = ApiMessage {
                message_type: ApiMessageType::GetAllConceptsResponse.into(),
                message_id: request.message_id,
                all_concepts_response: Some(GetAllConceptsResponse::default()),
                ..ApiMessage::default()
            };
            // Written in two parts, as a socket may deliver it.
            let bytes = answer.encode_length_delimited_to_vec();
            stream.write_all(&bytes[..1]).unwrap();
            thread::sleep(Duration::from_millis(20));
            stream.write_all(&bytes[1..]).unwrap();
            request
        });
        let stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        let mut connection = Connection::new(stream).unwrap();
        let answer = connection
            .ask(ApiMessage {
                message_type: ApiMessageType::GetAllConceptsRequest.into(),
                all_concepts_request: Some(GetAllConceptsRequest {}),
                ..ApiMessage::default()
            })
            .unwrap();
        let request = server.join().unwrap();
        assert_eq!(request.message_id, 1);
        assert_eq!(
            request.message_type(),
            ApiMessageType::GetAllConceptsRequest
        );
        assert_eq!(answer.message_id, 1);
        assert!(answer.all_concepts_response.is_some());
    }

    #[test]
    fn a_varint_is_read_over_several_bytes() {
        assert_eq!(read_varint(&mut [0xac, 0x02].as_slice()).unwrap(), 300);
        assert!(read_varint(&mut [0x80].as_slice()).is_err());
    }
}
