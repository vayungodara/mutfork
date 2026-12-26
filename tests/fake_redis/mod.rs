//! The commands of Redis that the ledger example uses, in this process.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

#[derive(Clone)]
enum Value {
    Text(String),
    Hash(BTreeMap<String, String>),
    List(VecDeque<String>),
}

/// What one Redis holds in memory. A clone shares nothing with the original,
/// like the memory of a forked VM.
#[derive(Clone, Default)]
pub struct Store(HashMap<String, Value>);

impl Store {
    /// Runs commands written one a line, as `redis-cli --pipe` takes them.
    pub fn filled(commands: &str) -> Self {
        let mut store = Self::default();
        for line in commands.lines() {
            let words: Vec<String> = line.split(' ').map(str::to_owned).collect();
            let answer = store.run(&words);
            assert!(!answer.starts_with('-'), "{line}: {answer}");
        }
        store.run(&["SET", "ledger:process", "fake"].map(str::to_owned));
        store
    }

    fn text(&mut self, key: &str) -> &mut String {
        let zero = || Value::Text("0".to_owned());
        match self.0.entry(key.to_owned()).or_insert_with(zero) {
            Value::Text(text) => text,
            _ => panic!("{key} is no text"),
        }
    }

    fn hash(&mut self, key: &str) -> &mut BTreeMap<String, String> {
        let empty = || Value::Hash(BTreeMap::new());
        match self.0.entry(key.to_owned()).or_insert_with(empty) {
            Value::Hash(hash) => hash,
            _ => panic!("{key} is no hash"),
        }
    }

    fn list(&mut self, key: &str) -> &mut VecDeque<String> {
        let empty = || Value::List(VecDeque::new());
        match self.0.entry(key.to_owned()).or_insert_with(empty) {
            Value::List(list) => list,
            _ => panic!("{key} is no list"),
        }
    }

    /// Runs one command, and gives the answer as it goes over the wire.
    fn run(&mut self, words: &[String]) -> String {
        let bulk = |text: Option<&String>| match text {
            Some(text) => format!("${}\r\n{text}\r\n", text.len()),
            None => "$-1\r\n".to_owned(),
        };
        let add = |number: &mut String, by: &str| {
            let sum = number.parse::<i64>().expect("a number") + by.parse::<i64>().expect("one");
            *number = sum.to_string();
            format!(":{sum}\r\n")
        };
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        match words[..] {
            ["SET", key, _, "NX"] if self.0.contains_key(key) => bulk(None),
            ["SET", key, value] | ["SET", key, value, "NX"] => {
                *self.text(key) = value.to_owned();
                "+OK\r\n".to_owned()
            }
            ["GET", key] => bulk(Some(self.text(key))),
            ["INCR", key] => add(self.text(key), "1"),
            ["HSET", key, field, value] => {
                self.hash(key).insert(field.to_owned(), value.to_owned());
                ":1\r\n".to_owned()
            }
            ["HGET", key, field] => bulk(self.hash(key).get(field)),
            ["HINCRBY", key, field, by] => {
                let hash = self.hash(key);
                add(hash.entry(field.to_owned()).or_insert("0".to_owned()), by)
            }
            ["HVALS", key] => {
                let values = self.hash(key).values();
                let head = format!("*{}\r\n", values.len());
                values.fold(head, |all, value| all + &bulk(Some(value)))
            }
            ["RPUSH", key, value] => {
                self.list(key).push_back(value.to_owned());
                format!(":{}\r\n", self.list(key).len())
            }
            ["LPOP", key] => bulk(self.list(key).pop_front().as_ref()),
            ["LLEN", key] => format!(":{}\r\n", self.list(key).len()),
            ["DBSIZE"] => format!(":{}\r\n", self.0.len()),
            ["INFO", "server"] => bulk(Some(&"# Server\r\nrun_id:fake\r\n".to_owned())),
            _ => format!("-ERR unknown command {words:?}\r\n"),
        }
    }
}

/// Serves the store on a port of its own until the process ends, and gives the
/// address.
pub fn serve(store: Store) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address = listener.local_addr().expect("it has an address");
    let store = Arc::new(Mutex::new(store));
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let store = Arc::clone(&store);
            // Ends with an error when the client goes, which is all it can do.
            thread::spawn(move || answer(&stream, &store));
        }
    });
    address.to_string()
}

fn answer(stream: &TcpStream, store: &Mutex<Store>) -> io::Result<()> {
    let mut input = BufReader::new(stream);
    let mut output = stream;
    let length = |input: &mut BufReader<&TcpStream>| -> io::Result<usize> {
        let mut line = String::new();
        input.read_line(&mut line)?;
        let digits = line.trim_end().trim_start_matches(['*', '$']);
        digits.parse().map_err(io::Error::other)
    };
    loop {
        let mut words = Vec::new();
        for _ in 0..length(&mut input)? {
            let mut word = vec![0; length(&mut input)? + 2];
            input.read_exact(&mut word)?;
            let word = String::from_utf8(word).map_err(io::Error::other)?;
            words.push(word.trim_end_matches("\r\n").to_owned());
        }
        let answer = store.lock().expect("lock poisoned").run(&words);
        output.write_all(answer.as_bytes())?;
    }
}
