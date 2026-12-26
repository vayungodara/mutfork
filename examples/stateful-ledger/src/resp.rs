//! The little of Redis's protocol the ledger needs, over one connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;

/// What Redis answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    Nil,
    Int(i64),
    Text(String),
    List(Vec<Reply>),
}

/// A connection to Redis.
pub struct Redis {
    stream: BufReader<TcpStream>,
}

impl Redis {
    pub fn connect(address: &str) -> io::Result<Self> {
        let stream = BufReader::new(TcpStream::connect(address)?);
        Ok(Self { stream })
    }

    /// Sends one command, and gives its answer. An error of Redis is an `Err`.
    pub fn call(&mut self, words: &[&str]) -> io::Result<Reply> {
        let mut command = Vec::new();
        write!(command, "*{}\r\n", words.len())?;
        for word in words {
            write!(command, "${}\r\n{word}\r\n", word.len())?;
        }
        // In one piece, so that no part of it waits for an acknowledgement.
        self.stream.get_mut().write_all(&command)?;
        self.reply()
    }

    /// Sends a command whose answer is a number. No answer counts as 0.
    pub fn int(&mut self, words: &[&str]) -> io::Result<i64> {
        match self.call(words)? {
            Reply::Int(value) => Ok(value),
            Reply::Text(text) => number(&text),
            Reply::Nil => Ok(0),
            Reply::List(_) => Err(unexpected("a list where a number belongs")),
        }
    }

    fn reply(&mut self) -> io::Result<Reply> {
        let mut line = String::new();
        self.stream.read_line(&mut line)?;
        let line = line.trim_end();
        let Some((kind, rest)) = line.split_at_checked(1) else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        match kind {
            "+" => Ok(Reply::Text(rest.to_owned())),
            ":" => number(rest).map(Reply::Int),
            "$" => match usize::try_from(number(rest)?) {
                Ok(length) => self.text(length).map(Reply::Text),
                Err(_) => Ok(Reply::Nil),
            },
            "*" => {
                let replies = (0..number(rest)?).map(|_| self.reply());
                replies.collect::<io::Result<_>>().map(Reply::List)
            }
            _ => Err(unexpected(line)),
        }
    }

    fn text(&mut self, length: usize) -> io::Result<String> {
        let mut text = vec![0; length];
        self.stream.read_exact(&mut text)?;
        self.stream.read_exact(&mut [0; 2])?;
        String::from_utf8(text).map_err(|_| unexpected("text that is not UTF-8"))
    }
}

/// Reads `account=amount`, which is how the journal and the payouts are kept.
pub fn entry(text: &str) -> io::Result<(&str, i64)> {
    let (account, amount) = text.split_once('=').ok_or_else(|| unexpected(text))?;
    Ok((account, number(amount)?))
}

fn number(text: &str) -> io::Result<i64> {
    text.parse().map_err(|_| unexpected(text))
}

fn unexpected(what: &str) -> io::Error {
    io::Error::other(format!("Redis answered with {what}"))
}
