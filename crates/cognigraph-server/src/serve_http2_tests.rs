//! An HTTP/2 client says how much of each answer it takes. One that takes
//! nothing loses the answer and not the connection; one that takes a little at
//! a time gets the whole.

use std::collections::HashMap;

use super::unread::{PIECE, SEND, server};
use super::*;

/// A client that sends frames as it is told and answers every ping.
struct Client {
    stream: TcpStream,
    /// Bytes of the bodies, by stream.
    received: HashMap<u32, usize>,
    /// Streams that ended, and whether they were reset.
    ended: HashMap<u32, bool>,
    pings: usize,
}

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const RESET: u8 = 3;
const SETTINGS: u8 = 4;
const PING: u8 = 6;
const WINDOW_UPDATE: u8 = 8;
/// On DATA and HEADERS the end of the stream, on SETTINGS and PING the answer.
const LAST: u8 = 1;

impl Client {
    /// `window` is how much it takes of each answer until it says more.
    async fn connect(addr: SocketAddr, window: u32) -> Self {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n")
            .await
            .unwrap();
        let mut client = Self {
            stream,
            received: HashMap::new(),
            ended: HashMap::new(),
            pings: 0,
        };
        let mut initial_window_size = vec![0, 4];
        initial_window_size.extend(window.to_be_bytes());
        client.send(SETTINGS, 0, 0, &initial_window_size).await;
        client
    }

    async fn send(&mut self, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
        let mut frame = (payload.len() as u32).to_be_bytes()[1..].to_vec();
        frame.extend([kind, flags]);
        frame.extend(stream.to_be_bytes());
        frame.extend(payload);
        self.stream.write_all(&frame).await.unwrap();
    }

    /// GET http `path`, authority "test", in one HEADERS frame.
    async fn ask(&mut self, stream: u32, path: &str) {
        let mut head = vec![0x82, 0x86, 0x44, path.len() as u8];
        head.extend(path.as_bytes());
        head.extend([0x41, 4]);
        head.extend(b"test");
        self.send(HEADERS, 4 | LAST, stream, &head).await;
    }

    /// Take `bytes` more of the answer, and of all of them.
    async fn take(&mut self, stream: u32, bytes: u32) {
        self.send(WINDOW_UPDATE, 0, stream, &bytes.to_be_bytes())
            .await;
        self.send(WINDOW_UPDATE, 0, 0, &bytes.to_be_bytes()).await;
    }

    /// Reads what comes until `time` has passed or the server has closed the
    /// connection, which is the answer.
    async fn read_for(&mut self, time: Duration) -> bool {
        let until = tokio::time::Instant::now() + time;
        loop {
            let mut head = [0; 9];
            // A head is only ever waited for here, so none is cut in half.
            let ready = tokio::time::timeout_at(until, self.stream.peek(&mut head)).await;
            match ready {
                Err(_) => return false,
                Ok(Err(_) | Ok(0)) => return true,
                Ok(Ok(_)) => {}
            }
            if self.stream.read_exact(&mut head).await.is_err() {
                return true;
            }
            let length = u32::from_be_bytes([0, head[0], head[1], head[2]]) as usize;
            let (kind, flags) = (head[3], head[4]);
            let stream = u32::from_be_bytes([head[5], head[6], head[7], head[8]]);
            let mut payload = vec![0; length];
            self.stream.read_exact(&mut payload).await.unwrap();
            match kind {
                DATA => *self.received.entry(stream).or_default() += length,
                RESET => drop(self.ended.insert(stream, true)),
                SETTINGS if flags & LAST == 0 => self.send(SETTINGS, LAST, 0, &[]).await,
                PING if flags & LAST == 0 => {
                    self.pings += 1;
                    self.send(PING, LAST, 0, &payload).await;
                }
                _ => {}
            }
            if matches!(kind, DATA | HEADERS) && flags & LAST != 0 {
                self.ended.insert(stream, false);
            }
        }
    }
}

#[tokio::test]
async fn an_answer_whose_client_takes_nothing_of_it_is_given_up() {
    let (addr, held, _stop) = server().await;
    let mut client = Client::connect(addr, 0).await;
    client.ask(1, "/large").await;
    let started = Instant::now();
    while held.load(Ordering::SeqCst) == 0 {
        assert!(!client.read_for(Duration::from_millis(5)).await);
    }
    while held.load(Ordering::SeqCst) == 1 {
        assert!(started.elapsed() < Duration::from_secs(10), "never dropped");
        assert!(!client.read_for(Duration::from_millis(20)).await);
    }
    let took = started.elapsed();
    assert!(took >= SEND - Duration::from_millis(100), "{took:?}");
    assert!(took < SEND * 4, "{took:?}");
    assert!(client.pings > 0, "the client is there");

    // The connection serves its other streams.
    client.ask(3, "/fine").await;
    client.take(3, 100).await;
    assert!(!client.read_for(SEND).await);
    assert_eq!(client.received.get(&3), Some(&4));
    assert_eq!(client.ended.get(&3), Some(&false));

    // The answer that was given up does not look like a whole one.
    client.take(1, 1 << 20).await;
    assert!(!client.read_for(SEND).await);
    assert_eq!(client.ended.get(&1), Some(&true));
}

#[tokio::test]
async fn a_client_that_takes_a_part_and_no_more_loses_the_rest() {
    let (addr, held, _stop) = server().await;
    let mut client = Client::connect(addr, 50_000).await;
    client.ask(1, "/large").await;
    let started = Instant::now();
    client.read_for(SEND / 4).await;
    assert_eq!(client.received.get(&1), Some(&50_000));
    assert_eq!(held.load(Ordering::SeqCst), 1);
    while held.load(Ordering::SeqCst) == 1 {
        assert!(started.elapsed() < Duration::from_secs(10), "never dropped");
        assert!(!client.read_for(Duration::from_millis(20)).await);
    }
}

#[tokio::test]
async fn a_client_that_takes_a_little_at_a_time_gets_the_whole() {
    let (addr, _, _stop) = server().await;
    let mut client = Client::connect(addr, 0).await;
    client.ask(1, "/medium").await;
    let started = Instant::now();
    while !client.ended.contains_key(&1) {
        assert!(started.elapsed() < Duration::from_secs(20), "never ended");
        client.take(1, 64 * 1024).await;
        assert!(!client.read_for(SEND / 4).await);
    }
    assert_eq!(client.received.get(&1), Some(&PIECE));
    assert_eq!(client.ended.get(&1), Some(&false));
    assert!(started.elapsed() > SEND * 3, "{:?}", started.elapsed());
}

/// The second half comes long after the client could have taken it.
#[tokio::test]
async fn an_answer_that_is_not_ready_is_waited_for() {
    let (addr, _, _stop) = server().await;
    let mut client = Client::connect(addr, 1 << 20).await;
    client.ask(1, "/halves").await;
    assert!(!client.read_for(SEND * 5).await);
    assert_eq!(client.received.get(&1), Some(&8));
    assert_eq!(client.ended.get(&1), Some(&false));
}
