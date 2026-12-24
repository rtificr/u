//! Bounded JSON-RPC framing. A bad JSON payload is recoverable once its complete
//! frame has been read. Invalid framing terminates the stream without guessing
//! how many bytes belong to the following request.

use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};

const HEADER_LIMIT: u64 = 8192;
const BODY_LIMIT: usize = 32 * 1024 * 1024;

pub enum Frame {
    Message(Value),
    BadJson,
    Eof,
}

pub fn read_message(input: &mut impl BufRead) -> io::Result<Frame> {
    let invalid = |reason| io::Error::new(io::ErrorKind::InvalidData, reason);
    let mut headers = input.take(HEADER_LIMIT);
    let mut length = None;
    loop {
        let mut line = String::new();
        if headers.read_line(&mut line)? == 0 {
            return if headers.limit() == HEADER_LIMIT {
                Ok(Frame::Eof)
            } else {
                Err(invalid("truncated or oversized headers"))
            };
        }
        if !line.ends_with('\n') {
            return Err(invalid("unterminated header"));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        let (key, value) = line.split_once(':').ok_or_else(|| invalid("bad header"))?;
        if key.eq_ignore_ascii_case("Content-Length") {
            if length.is_some() {
                return Err(invalid("duplicate Content-Length"));
            }
            length = Some(
                value
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n <= BODY_LIMIT)
                    .ok_or_else(|| invalid("invalid or oversized Content-Length"))?,
            );
        }
    }
    let mut body = vec![0; length.ok_or_else(|| invalid("missing Content-Length"))?];
    input.read_exact(&mut body)?;
    Ok(match serde_json::from_slice(&body) {
        Ok(message) => Frame::Message(message),
        Err(_) => Frame::BadJson,
    })
}

pub fn reply(request: &Value, result: Value) {
    if let Some(id) = request.get("id") {
        // Move the prepared result into the envelope. Using json! on
        // an existing Value re-serializes every item in large completions.
        let mut message = json!({"jsonrpc":"2.0", "id":id});
        message["result"] = result;
        send(message);
    }
}

pub fn error(request: &Value, code: i32, message: &str) {
    if let Some(id) = request.get("id") {
        send(json!({"jsonrpc":"2.0", "id":id, "error":{"code":code,"message":message}}));
    }
}

pub fn notify(method: &str, params: Value) {
    let mut message = json!({"jsonrpc":"2.0", "method":method});
    message["params"] = params;
    send(message);
}

fn send(message: Value) {
    let Ok(body) = serde_json::to_vec(&message) else {
        return;
    };
    let mut output = io::stdout().lock();
    let _ = write!(output, "Content-Length: {}\r\n\r\n", body.len())
        .and_then(|_| output.write_all(&body))
        .and_then(|_| output.flush());
}

pub fn request(id: &str, method: &str, params: Value) {
    send(json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn consumes_invalid_json_then_reads_next_frame() {
        let mut input = &b"Content-Length: 1\r\n\r\n!content-length: 2\r\n\r\n{}"[..];
        assert!(matches!(read_message(&mut input), Ok(Frame::BadJson)));
        assert!(matches!(read_message(&mut input), Ok(Frame::Message(_))));
        assert!(matches!(read_message(&mut input), Ok(Frame::Eof)));
    }

    #[test]
    fn rejects_bad_lengths_and_header_floods() {
        for input in [
            "Content-Length: 999999999999\r\n\r\n",
            "Content-Length: 1\r\nContent-Length: 1\r\n\r\nx",
            "Content-Length: -1\r\n\r\n",
            "Content-Length: 2\r\n\r\n{",
            &"x".repeat(9000),
        ] {
            assert!(read_message(&mut input.as_bytes()).is_err());
        }
    }
}
