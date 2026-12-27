//! The little of PostgreSQL's protocol the shop needs, over one connection.
//! <https://www.postgresql.org/docs/17/protocol-message-formats.html>

use std::fmt::Display;
use std::io::{self, BufReader, Read, Write};
use std::net::TcpStream;

/// Version 3.0 of the protocol.
const VERSION: i32 = 196_608;

/// One row of an answer. No query of the shop gives a NULL, so one is an error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row(Vec<String>);

impl Row {
    /// The column at this place, from 0.
    pub fn text(&self, column: usize) -> io::Result<&str> {
        let text = self.0.get(column).map(String::as_str);
        text.ok_or_else(|| unexpected("too few columns"))
    }

    pub fn int(&self, column: usize) -> io::Result<i64> {
        let text = self.text(column)?;
        text.parse().map_err(|_| unexpected(text))
    }
}

/// A connection to one database.
pub struct Pg {
    stream: BufReader<TcpStream>,
}

impl Pg {
    /// Connects to `host:port/database`. The server must ask for no password.
    pub fn connect(address: &str, user: &str) -> io::Result<Self> {
        let (host, database) = address
            .split_once('/')
            .ok_or_else(|| io::Error::other("an address is host:port/database"))?;
        let stream = BufReader::new(TcpStream::connect(host)?);
        let mut pg = Self { stream };
        let mut hello = VERSION.to_be_bytes().to_vec();
        for word in ["user", user, "database", database, ""] {
            put_text(&mut hello, word)?;
        }
        pg.stream.get_mut().write_all(&with_length(hello)?)?;
        pg.answer()?;
        Ok(pg)
    }

    /// Runs one statement and gives its rows. `$1` stands for the first value,
    /// which is sent apart from the statement. An error of PostgreSQL is an `Err`.
    pub fn query(&mut self, sql: &str, values: &[&dyn Display]) -> io::Result<Vec<Row>> {
        // The unnamed statement, with types for PostgreSQL to work out.
        let mut parse = Vec::new();
        put_text(&mut parse, "")?;
        put_text(&mut parse, sql)?;
        put_count(&mut parse, 0)?;
        // The unnamed portal, with every value and every column as text.
        let mut bind = Vec::new();
        put_text(&mut bind, "")?;
        put_text(&mut bind, "")?;
        put_count(&mut bind, 0)?;
        put_count(&mut bind, values.len())?;
        for value in values {
            let value = value.to_string();
            bind.extend(size(value.len())?);
            bind.extend(value.as_bytes());
        }
        put_count(&mut bind, 0)?;
        // The unnamed portal again, and all of its rows.
        let mut execute = Vec::new();
        put_text(&mut execute, "")?;
        execute.extend(0_i32.to_be_bytes());

        let mut request = Vec::new();
        for (kind, body) in [
            (b'P', parse),
            (b'B', bind),
            (b'E', execute),
            (b'S', Vec::new()),
        ] {
            request.push(kind);
            request.extend(with_length(body)?);
        }
        self.stream.get_mut().write_all(&request)?;
        self.answer()
    }

    /// Runs a statement whose answer is one number.
    pub fn int(&mut self, sql: &str, values: &[&dyn Display]) -> io::Result<i64> {
        let rows = self.query(sql, values)?;
        rows.first().ok_or_else(|| unexpected("no row"))?.int(0)
    }

    /// Reads until the server is ready for the next statement, also after an
    /// error, so that the connection can go on.
    fn answer(&mut self) -> io::Result<Vec<Row>> {
        let mut rows = Vec::new();
        let mut failure = None;
        loop {
            let (kind, body) = self.message()?;
            let mut body = body.as_slice();
            match kind {
                b'Z' => return failure.map_or(Ok(rows), Err),
                b'D' => match row(&mut body) {
                    Ok(row) => rows.push(row),
                    Err(error) => failure = Some(error),
                },
                b'E' => failure = Some(server_error(body)),
                b'R' => match take(&mut body)? {
                    [0, 0, 0, 0] => {}
                    _ => return Err(unexpected("a request for a password")),
                },
                // Settings, notices and that a step is done.
                _ => {}
            }
        }
    }

    fn message(&mut self) -> io::Result<(u8, Vec<u8>)> {
        let [kind] = take(&mut self.stream)?;
        let length = i32::from_be_bytes(take(&mut self.stream)?);
        // The length counts its own 4 bytes too.
        let length = usize::try_from(length)
            .ok()
            .and_then(|all| all.checked_sub(4));
        let mut body = vec![0; length.ok_or_else(|| unexpected("no length"))?];
        self.stream.read_exact(&mut body)?;
        Ok((kind, body))
    }
}

fn row(body: &mut &[u8]) -> io::Result<Row> {
    let columns = u16::from_be_bytes(take(body)?);
    let column = |_| {
        let length = i32::from_be_bytes(take(body)?);
        let length = usize::try_from(length).map_err(|_| unexpected("NULL"))?;
        let mut text = vec![0; length];
        body.read_exact(&mut text)?;
        String::from_utf8(text).map_err(|_| unexpected("text that is not UTF-8"))
    };
    (0..columns).map(column).collect::<io::Result<_>>().map(Row)
}

/// The severity, code and message among the fields of an error, each of which
/// is a letter and a text.
fn server_error(body: &[u8]) -> io::Error {
    let body = String::from_utf8_lossy(body);
    let fields = body.split('\0');
    let said: Vec<&str> = fields
        .filter_map(|field| field.strip_prefix(['S', 'C', 'M']))
        .collect();
    io::Error::other(format!("PostgreSQL: {}", said.join(" ")))
}

fn take<const N: usize>(from: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    from.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// Puts the length in front, which counts its own 4 bytes too.
fn with_length(body: Vec<u8>) -> io::Result<Vec<u8>> {
    let mut message = vec![0; 4];
    message.extend(body);
    let length = size(message.len())?;
    message[..4].copy_from_slice(&length);
    Ok(message)
}

fn size(length: usize) -> io::Result<[u8; 4]> {
    let length = i32::try_from(length).map_err(io::Error::other)?;
    Ok(length.to_be_bytes())
}

fn put_count(message: &mut Vec<u8>, count: usize) -> io::Result<()> {
    let count = i16::try_from(count).map_err(io::Error::other)?;
    message.extend(count.to_be_bytes());
    Ok(())
}

/// A text ends with a zero, so none can be in it.
fn put_text(message: &mut Vec<u8>, text: &str) -> io::Result<()> {
    if text.contains('\0') {
        return Err(io::Error::other("a text with a zero in it"));
    }
    message.extend(text.as_bytes());
    message.push(0);
    Ok(())
}

fn unexpected(what: &str) -> io::Error {
    io::Error::other(format!("PostgreSQL answered with {what}"))
}
