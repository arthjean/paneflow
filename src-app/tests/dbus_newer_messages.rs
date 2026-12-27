use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(20);
const METHOD_RETURN: u8 = 2;
const SIGNAL: u8 = 4;
const NO_FLAG: u8 = 0;
const UNKNOWN_FLAG: u8 = 0x40;
const PATH: u8 = 1;
const INTERFACE: u8 = 2;
const MEMBER: u8 = 3;
const REPLY_SERIAL: u8 = 5;
const SIGNATURE: u8 = 8;
const UNKNOWN_FIELD: u8 = 10;
const LAST_UNKNOWN_FIELD: u8 = 255;

struct Fields(Vec<u8>);

impl Fields {
    fn new() -> Self {
        Self(Vec::new())
    }

    fn raw(mut self, code: u8, signature: &str, value: &[u8]) -> Self {
        self.align(8);
        self.0.push(code);
        self.0.push(u8::try_from(signature.len()).unwrap());
        self.0.extend(signature.as_bytes());
        self.0.push(0);
        self.0.extend(value);
        self
    }

    fn text(self, code: u8, signature: &str, text: &str) -> Self {
        let mut value = u32::try_from(text.len()).unwrap().to_le_bytes().to_vec();
        value.extend(text.as_bytes());
        value.push(0);
        self.raw(code, signature, &value)
    }

    fn align(&mut self, alignment: usize) {
        self.0.resize(self.0.len().next_multiple_of(alignment), 0);
    }
}

fn message(kind: u8, flags: u8, fields: Fields, body: &[u8]) -> Vec<u8> {
    let mut bytes = vec![b'l', kind, flags, 1];
    bytes.extend(u32::try_from(body.len()).unwrap().to_le_bytes());
    bytes.extend(1u32.to_le_bytes());
    bytes.extend(u32::try_from(fields.0.len()).unwrap().to_le_bytes());
    bytes.extend(fields.0);
    bytes.resize(bytes.len().next_multiple_of(8), 0);
    bytes.extend(body);
    bytes
}

fn signal(flags: u8, extra: impl FnOnce(Fields) -> Fields) -> Vec<u8> {
    let fields = Fields::new().text(PATH, "o", "/dev/paneflow/Test").text(
        INTERFACE,
        "s",
        "dev.paneflow.Test",
    );
    let fields = extra(fields).text(MEMBER, "s", "Changed");
    message(SIGNAL, flags, fields, &[])
}

fn reply(serial: [u8; 4], text: &str) -> Vec<u8> {
    let mut body = u32::try_from(text.len()).unwrap().to_le_bytes().to_vec();
    body.extend(text.as_bytes());
    body.push(0);
    let fields = Fields::new()
        .raw(REPLY_SERIAL, "u", &serial)
        .raw(SIGNATURE, "g", &[1, b's', 0]);
    message(METHOD_RETURN, NO_FLAG, fields, &body)
}

fn read_line(stream: &mut UnixStream) -> std::io::Result<String> {
    let mut line = Vec::new();
    while !line.ends_with(b"\r\n") {
        let mut byte = [0];
        stream.read_exact(&mut byte)?;
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn read_call(stream: &mut UnixStream) -> std::io::Result<[u8; 4]> {
    let mut start = [0; 16];
    stream.read_exact(&mut start)?;
    let word = |at: usize| u32::from_le_bytes(start[at..at + 4].try_into().unwrap()) as usize;
    let mut rest = vec![0; word(12).next_multiple_of(8) + word(4)];
    stream.read_exact(&mut rest)?;
    Ok(start[8..12].try_into().unwrap())
}

fn serve_bus(mut stream: UnixStream, incoming: &[u8]) -> std::io::Result<()> {
    loop {
        let line = read_line(&mut stream)?;
        let line = line.trim_start_matches('\0');
        if line.starts_with("AUTH") {
            stream.write_all(b"OK 0123456789abcdef0123456789abcdef\r\n")?;
        } else if line.starts_with("NEGOTIATE_UNIX_FD") {
            stream.write_all(b"AGREE_UNIX_FD\r\n")?;
        } else if line.starts_with("BEGIN") {
            break;
        }
    }
    let hello = read_call(&mut stream)?;
    stream.write_all(&reply(hello, ":1.7"))?;
    stream.write_all(incoming)?;
    loop {
        let call = read_call(&mut stream)?;
        stream.write_all(&reply(call, "answered"))?;
    }
}

fn answer_after(incoming: Vec<u8>) -> zbus::Result<String> {
    let (client, bus) = UnixStream::pair().unwrap();
    std::thread::spawn(move || serve_bus(bus, &incoming));
    let call = async {
        let connection = zbus::connection::Builder::async_io_unix_stream(client)
            .build()
            .await?;
        connection
            .call_method(
                Some("dev.paneflow.Test"),
                "/dev/paneflow/Test",
                Some("dev.paneflow.Test"),
                "Ask",
                &(),
            )
            .await?
            .body()
            .deserialize::<String>()
    };
    smol::block_on(smol::future::or(call, async {
        smol::Timer::after(DEADLINE).await;
        Err(zbus::Error::Failure("no answer in time".to_string()))
    }))
}

fn stays_connected_after(incoming: Vec<u8>) {
    assert_eq!(answer_after(incoming), Ok("answered".to_string()));
}

#[test]
fn a_known_message_leaves_the_desktop_connection_open() {
    stays_connected_after(signal(NO_FLAG, |fields| fields));
}

#[test]
fn an_unknown_header_field_leaves_the_desktop_connection_open() {
    stays_connected_after(signal(NO_FLAG, |fields| {
        fields.text(UNKNOWN_FIELD, "s", "later")
    }));
}

#[test]
fn repeated_unknown_header_fields_of_any_type_leave_the_desktop_connection_open() {
    let mut dictionary = 17u32.to_le_bytes().to_vec();
    dictionary.extend([0; 4]);
    dictionary.extend([1, 0, 0, 0, b'k', 0, 2, b'a', b'y', 0, 0, 0]);
    dictionary.extend([1, 0, 0, 0, 9]);
    stays_connected_after(signal(NO_FLAG, |fields| {
        fields
            .raw(UNKNOWN_FIELD, "u", &[7, 0, 0, 0])
            .raw(UNKNOWN_FIELD, "a{sv}", &dictionary)
            .raw(LAST_UNKNOWN_FIELD, "v", &[1, b'y', 0, 7])
    }));
}

#[test]
fn an_unknown_header_field_with_a_missing_descriptor_leaves_the_desktop_connection_open() {
    stays_connected_after(signal(NO_FLAG, |fields| {
        fields.raw(UNKNOWN_FIELD, "h", &[7, 0, 0, 0]).raw(
            UNKNOWN_FIELD,
            "v",
            &[1, b'h', 0, 0, 7, 0, 0, 0],
        )
    }));
}

#[test]
fn an_unknown_flag_leaves_the_desktop_connection_open() {
    stays_connected_after(signal(UNKNOWN_FLAG, |fields| fields));
}
