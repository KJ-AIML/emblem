//! JSON-RPC 2.0 over stdio, as MCP's stdio transport uses it: one message per line, UTF-8, no
//! embedded newline. Written by hand: there is no MCP SDK here.
//!
//! Everything that reaches this module is hostile input (an agent's stdin): the reader is
//! bounded, nothing is trusted to have a shape, and nothing here can panic.
//!
//! - A line over `MAX_LINE` bytes is refused (`-32600`, `id` null) and skipped to its newline
//!   without being kept.
//! - A line that is not JSON is `-32700`; a batch (an array) and anything that is not a request,
//!   a notification or a response is `-32600`; an `id` that is not a string or an integer is
//!   `-32600`; `params` that is not an object is `-32602`.
//! - A notification (no `id`) is never answered, whatever it holds. A response from the client
//!   (`result` or `error`, no `method`) is ignored: this server sends no request of its own.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value, json};

/// The longest request line, in bytes (the newline not counted): 1 MiB.
pub const MAX_LINE: usize = 1 << 20;

/// The text is not JSON.
pub const PARSE_ERROR: i64 = -32700;
/// The JSON is not a request this server takes (a batch, a wrong shape, a bad `id`, too long).
pub const INVALID_REQUEST: i64 = -32600;
/// No such method.
pub const METHOD_NOT_FOUND: i64 = -32601;
/// The method's params are missing, extra or of the wrong type.
pub const INVALID_PARAMS: i64 = -32602;

/// What reading one line gave.
#[derive(Debug, PartialEq, Eq)]
pub enum Line {
    /// A line, its newline (and a carriage return before it) taken off.
    Text(Vec<u8>),
    /// More than `max` bytes before a newline: the line was read to its end and dropped, never
    /// kept whole.
    TooLong,
    /// The end of the input.
    End,
}

/// Reads one line of at most `max` bytes. A longer one is consumed to its newline, a buffer at a
/// time, and reported as `TooLong`: at most `max + 1` bytes are ever held.
pub fn read_line(reader: &mut impl BufRead, max: usize) -> io::Result<Line> {
    let mut line: Vec<u8> = Vec::new();
    let mut too_long = false;
    let mut read_any = false;
    loop {
        let (used, found) = {
            let chunk = match reader.fill_buf() {
                Ok(chunk) => chunk,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if chunk.is_empty() {
                break;
            }
            read_any = true;
            let end = chunk.iter().position(|b| *b == b'\n');
            let upto = end.unwrap_or(chunk.len());
            if !too_long {
                let room = max.saturating_add(1).saturating_sub(line.len());
                let take = upto.min(room);
                line.extend_from_slice(chunk.get(..take).unwrap_or_default());
                if take < upto || line.len() > max {
                    too_long = true;
                    line.clear();
                }
            }
            (
                end.map_or(chunk.len(), |at| at.saturating_add(1)),
                end.is_some(),
            )
        };
        reader.consume(used);
        if found {
            break;
        }
    }
    if !read_any {
        return Ok(Line::End);
    }
    if too_long {
        return Ok(Line::TooLong);
    }
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    Ok(Line::Text(line))
}

/// What a line was, once read.
#[derive(Debug, PartialEq)]
pub enum Incoming {
    /// A request to answer: its `id` (a string or an integer, as sent), the method and its params.
    Request {
        id: Value,
        method: String,
        params: Map<String, Value>,
    },
    /// A notification: nothing is answered.
    Notification { method: String },
    /// Something that is answered with nothing (a response from the client, a blank line).
    Ignore,
    /// Something to refuse: the error to answer, with the `id` to answer it under (`null` when
    /// the message had none we can use).
    Refuse {
        id: Value,
        code: i64,
        message: &'static str,
    },
}

fn refuse(id: Value, code: i64, message: &'static str) -> Incoming {
    Incoming::Refuse { id, code, message }
}

/// Is `id` one JSON-RPC lets a request have, and MCP too: a string or an integer (not `null`)?
fn is_usable_id(id: &Value) -> bool {
    match id {
        Value::String(_) => true,
        Value::Number(n) => n.is_i64() || n.is_u64(),
        _ => false,
    }
}

/// Reads one line as a JSON-RPC message (see the module docs).
pub fn classify(line: &[u8]) -> Incoming {
    if line.iter().all(u8::is_ascii_whitespace) {
        return Incoming::Ignore;
    }
    let Ok(value) = serde_json::from_slice::<Value>(line) else {
        return refuse(Value::Null, PARSE_ERROR, "the line is not JSON");
    };
    let object = match value {
        Value::Object(object) => object,
        Value::Array(_) => {
            return refuse(
                Value::Null,
                INVALID_REQUEST,
                "batches are not supported: send one message per line",
            );
        }
        _ => {
            return refuse(Value::Null, INVALID_REQUEST, "a message is a JSON object");
        }
    };
    // The id to answer under: the message's own when it is a usable one, else null.
    let id = object
        .get("id")
        .filter(|id| is_usable_id(id))
        .cloned()
        .unwrap_or(Value::Null);
    if object.get("jsonrpc") != Some(&json!("2.0")) {
        return refuse(id, INVALID_REQUEST, "jsonrpc must be \"2.0\"");
    }
    let Some(method) = object.get("method") else {
        // A response to a request of ours (we send none), or not a message at all.
        let is_response = object.contains_key("id")
            && (object.contains_key("result") || object.contains_key("error"));
        return if is_response {
            Incoming::Ignore
        } else {
            refuse(id, INVALID_REQUEST, "a message needs a method")
        };
    };
    let Some(method) = method.as_str() else {
        return refuse(id, INVALID_REQUEST, "method must be a string");
    };
    if let Some(sent) = object.get("id")
        && !is_usable_id(sent)
    {
        return refuse(
            Value::Null,
            INVALID_REQUEST,
            "id must be a string or an integer",
        );
    }
    let is_request = object.contains_key("id");
    if !is_request {
        return Incoming::Notification {
            method: method.to_owned(),
        };
    }
    let params = match object.get("params") {
        None | Some(Value::Null) => Map::new(),
        Some(Value::Object(params)) => params.clone(),
        Some(_) => return refuse(id, INVALID_PARAMS, "params must be an object"),
    };
    Incoming::Request {
        id,
        method: method.to_owned(),
        params,
    }
}

/// The answer of a request that went well.
pub fn result(id: &Value, result: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

/// The answer of a request that did not.
pub fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// Writes one message as one line and flushes it: the only thing this program writes to stdout.
pub fn write_message(out: &mut impl Write, message: &Value) -> io::Result<()> {
    let mut line = message.to_string();
    line.push('\n');
    out.write_all(line.as_bytes())?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn lines_of(bytes: &[u8], max: usize) -> Vec<Line> {
        let mut reader = Cursor::new(bytes.to_vec());
        let mut out = Vec::new();
        loop {
            match read_line(&mut reader, max).unwrap() {
                Line::End => return out,
                line => out.push(line),
            }
        }
    }

    #[test]
    fn lines_are_read_whole_and_the_last_one_may_lack_its_newline() {
        assert_eq!(
            lines_of(b"one\ntwo\r\n\nlast", 100),
            vec![
                Line::Text(b"one".to_vec()),
                Line::Text(b"two".to_vec()),
                Line::Text(Vec::new()),
                Line::Text(b"last".to_vec()),
            ]
        );
        assert_eq!(lines_of(b"", 10), Vec::<Line>::new());
    }

    /// A line over the limit is refused and skipped to its newline, and the lines after it are
    /// read as if nothing had happened; one of exactly the limit is read.
    #[test]
    fn an_oversize_line_is_skipped_not_kept() {
        let mut input = vec![b'x'; 11];
        input.extend_from_slice(b"\nok\n");
        assert_eq!(
            lines_of(&input, 10),
            vec![Line::TooLong, Line::Text(b"ok".to_vec())]
        );
        let exact = vec![b'y'; 10];
        let mut input = exact.clone();
        input.push(b'\n');
        assert_eq!(lines_of(&input, 10), vec![Line::Text(exact)]);
        // Over the limit with no newline at all, at the end of the input.
        assert_eq!(lines_of(&vec![b'z'; 500], 10), vec![Line::TooLong]);
        // Much larger than the buffer, with a tiny buffer: never more than `max + 1` bytes held.
        struct Tiny<'a>(&'a [u8]);
        impl io::Read for Tiny<'_> {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                let n = self.0.len().min(buf.len()).min(7);
                buf[..n].copy_from_slice(&self.0[..n]);
                self.0 = &self.0[n..];
                Ok(n)
            }
        }
        let big = vec![b'q'; 100_000];
        let mut input = big.clone();
        input.extend_from_slice(b"\nafter\n");
        let mut reader = io::BufReader::with_capacity(16, Tiny(&input));
        assert_eq!(read_line(&mut reader, 1_000).unwrap(), Line::TooLong);
        assert_eq!(
            read_line(&mut reader, 1_000).unwrap(),
            Line::Text(b"after".to_vec())
        );
    }

    fn refused(line: &str) -> (Value, i64) {
        match classify(line.as_bytes()) {
            Incoming::Refuse { id, code, .. } => (id, code),
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn requests_notifications_and_responses_are_told_apart() {
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":7,"method":"ping"}"#),
            Incoming::Request {
                id: json!(7),
                method: "ping".to_owned(),
                params: Map::new()
            }
        );
        assert_eq!(
            classify(
                br#"{"jsonrpc":"2.0","id":"a-1","method":"tools/call","params":{"name":"x"}}"#
            ),
            Incoming::Request {
                id: json!("a-1"),
                method: "tools/call".to_owned(),
                params: json!({ "name": "x" }).as_object().unwrap().clone()
            }
        );
        // `params: null` is no params.
        assert!(matches!(
            classify(br#"{"jsonrpc":"2.0","id":1,"method":"ping","params":null}"#),
            Incoming::Request { .. }
        ));
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#),
            Incoming::Notification {
                method: "notifications/initialized".to_owned()
            }
        );
        // A response from the client, and a blank line: nothing to do.
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":3,"result":{}}"#),
            Incoming::Ignore
        );
        assert_eq!(
            classify(br#"{"jsonrpc":"2.0","id":3,"error":{"code":1,"message":"x"}}"#),
            Incoming::Ignore
        );
        assert_eq!(classify(b"  \t"), Incoming::Ignore);
    }

    #[test]
    fn hostile_messages_are_refused_with_the_right_code() {
        for line in ["not json", "{\"jsonrpc\":", "{'a':1}"] {
            assert_eq!(refused(line), (Value::Null, PARSE_ERROR), "{line}");
        }
        // Batches, also an empty one.
        assert_eq!(
            refused(r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#),
            (Value::Null, INVALID_REQUEST)
        );
        assert_eq!(refused("[]"), (Value::Null, INVALID_REQUEST));
        // They are refused for being batches, in so many words (not as some other wrong shape).
        for batch in ["[]", r#"[{"jsonrpc":"2.0","id":1,"method":"ping"}]"#] {
            let Incoming::Refuse { message, .. } = classify(batch.as_bytes()) else {
                panic!("{batch}");
            };
            assert!(message.contains("batches are not supported"), "{message}");
        }
        // Not an object.
        for line in ["1", "\"ping\"", "true", "null"] {
            assert_eq!(refused(line), (Value::Null, INVALID_REQUEST), "{line}");
        }
        // Wrong or missing version, method, id types.
        assert_eq!(
            refused(r#"{"id":1,"method":"ping"}"#),
            (json!(1), INVALID_REQUEST)
        );
        assert_eq!(
            refused(r#"{"jsonrpc":"1.0","id":1,"method":"ping"}"#),
            (json!(1), INVALID_REQUEST)
        );
        assert_eq!(
            refused(r#"{"jsonrpc":"2.0","id":1}"#),
            (json!(1), INVALID_REQUEST)
        );
        assert_eq!(
            refused(r#"{"jsonrpc":"2.0","id":1,"method":5}"#),
            (json!(1), INVALID_REQUEST)
        );
        for id in ["null", "true", "1.5", "[1]", "{\"a\":1}", "1e3"] {
            assert_eq!(
                refused(&format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping"}}"#)),
                (Value::Null, INVALID_REQUEST),
                "id {id}"
            );
        }
        // Params that are not an object.
        for params in ["1", "\"x\"", "[1]", "true"] {
            assert_eq!(
                refused(&format!(
                    r#"{{"jsonrpc":"2.0","id":2,"method":"ping","params":{params}}}"#
                )),
                (json!(2), INVALID_PARAMS),
                "params {params}"
            );
        }
        // Invalid UTF-8 is not JSON.
        assert_eq!(
            classify(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\xff\"}"),
            Incoming::Refuse {
                id: Value::Null,
                code: PARSE_ERROR,
                message: "the line is not JSON"
            }
        );
        // A huge id integer is still an integer (u64); one over u64 is a float and refused.
        assert!(matches!(
            classify(br#"{"jsonrpc":"2.0","id":18446744073709551615,"method":"ping"}"#),
            Incoming::Request { .. }
        ));
        assert_eq!(
            refused(r#"{"jsonrpc":"2.0","id":18446744073709551616,"method":"ping"}"#),
            (Value::Null, INVALID_REQUEST)
        );
        // Deep nesting is refused by the JSON reader, not by a crash.
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        assert_eq!(refused(&deep).1, PARSE_ERROR);
    }

    #[test]
    fn answers_are_one_line_json_rpc() {
        let mut out = Vec::new();
        write_message(&mut out, &result(&json!(4), json!({ "a": "x\ny" }))).unwrap();
        write_message(&mut out, &error(&Value::Null, METHOD_NOT_FOUND, "no")).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            serde_json::from_str::<Value>(lines[0]).unwrap(),
            json!({ "jsonrpc": "2.0", "id": 4, "result": { "a": "x\ny" } })
        );
        assert_eq!(
            serde_json::from_str::<Value>(lines[1]).unwrap(),
            json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32601, "message": "no" } })
        );
    }
}
