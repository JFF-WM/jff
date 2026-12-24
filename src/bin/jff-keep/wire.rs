//! The Wayland wire format over a non-blocking socket.

use std::collections::VecDeque;
use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;

use anyhow::{bail, ensure, Context};
use rustix::io::Errno;
use rustix::net::{
    recvmsg, sendmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags,
};
use wayland_client::backend::protocol::{ArgumentType, Interface, MessageDesc};

/// What libwayland accepts in one message.
const MAX_FDS: usize = 28;
/// Above this much unsent data the other side stops being read.
const FULL: usize = 1 << 20;

/// An argument. `T` is how an object is written down: an id on the wire, an object inside.
#[derive(Clone, Debug)]
pub enum Arg<T> {
    /// `int`, `uint` and `fixed`: passed on as they are.
    Word(u32),
    Object(Option<T>),
    New(T),
    /// The new_id of `wl_registry.bind`, which carries its interface.
    NewAny(Vec<u8>, u32, T),
    Str(Option<Vec<u8>>),
    Array(Vec<u8>),
    Fd(Rc<OwnedFd>),
}

pub struct Message {
    pub id: u32,
    pub opcode: u16,
    body: Vec<u8>,
}

#[derive(Default)]
struct Chunk {
    data: Vec<u8>,
    fds: Vec<Rc<OwnedFd>>,
}

pub struct Wire {
    stream: UnixStream,
    input: Vec<u8>,
    fds: VecDeque<OwnedFd>,
    output: VecDeque<Chunk>,
    queued: usize,
}

impl Wire {
    pub fn new(stream: UnixStream) -> std::io::Result<Self> {
        stream.set_nonblocking(true)?;
        Ok(Self {
            stream,
            input: Vec::new(),
            fds: VecDeque::new(),
            output: VecDeque::new(),
            queued: 0,
        })
    }

    pub fn fd(&self) -> BorrowedFd<'_> {
        self.stream.as_fd()
    }

    pub fn has_output(&self) -> bool {
        !self.output.is_empty()
    }

    pub fn is_full(&self) -> bool {
        self.queued > FULL
    }

    /// Read what is there. `false` when the other side is gone.
    pub fn read(&mut self) -> bool {
        let mut data = [0u8; 16 * 1024];
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(253))];
        let mut control = RecvAncillaryBuffer::new(&mut space);
        let got = recvmsg(
            &self.stream,
            &mut [IoSliceMut::new(&mut data)],
            &mut control,
            RecvFlags::CMSG_CLOEXEC,
        );
        for message in control.drain() {
            if let RecvAncillaryMessage::ScmRights(fds) = message {
                self.fds.extend(fds);
            }
        }
        match got {
            Ok(got) => {
                self.input.extend_from_slice(&data[..got.bytes]);
                got.bytes > 0
            }
            Err(Errno::AGAIN | Errno::INTR) => true,
            Err(_) => false,
        }
    }

    pub fn next(&mut self) -> anyhow::Result<Option<Message>> {
        let Some(head) = self.input.get(..8) else {
            return Ok(None);
        };
        let id = u32::from_ne_bytes(head[..4].try_into()?);
        let word = u32::from_ne_bytes(head[4..].try_into()?);
        let size = (word >> 16) as usize;
        ensure!(
            size >= 8 && size.is_multiple_of(4),
            "bad message size {size}"
        );
        if self.input.len() < size {
            return Ok(None);
        }
        let body = self.input[8..size].to_vec();
        self.input.drain(..size);
        Ok(Some(Message {
            id,
            opcode: word as u16,
            body,
        }))
    }

    /// The arguments of `message`, with the interface of each new object.
    pub fn decode(
        &mut self,
        message: &Message,
        desc: &MessageDesc,
    ) -> anyhow::Result<Vec<Arg<u32>>> {
        let mut body = Reader(&message.body);
        let mut args = Vec::with_capacity(desc.signature.len());
        for kind in desc.signature {
            let arg = match kind {
                ArgumentType::Int | ArgumentType::Uint | ArgumentType::Fixed => {
                    Arg::Word(body.word()?)
                }
                ArgumentType::Object(_) => Arg::Object(Some(body.word()?).filter(|id| *id != 0)),
                ArgumentType::NewId if desc.child_interface.is_some() => Arg::New(body.word()?),
                // `bind`: the tables list the interface and version as arguments of their own.
                ArgumentType::NewId => match (args.pop(), args.pop()) {
                    (Some(Arg::Word(version)), Some(Arg::Str(Some(name)))) => {
                        Arg::NewAny(name, version, body.word()?)
                    }
                    _ => bail!("bind without an interface"),
                },
                ArgumentType::Str(_) => Arg::Str(body.string()?),
                ArgumentType::Array => Arg::Array(body.array()?),
                ArgumentType::Fd => Arg::Fd(Rc::new(self.fds.pop_front().context("missing fd")?)),
            };
            args.push(arg);
        }
        Ok(args)
    }

    /// One byte with `fd`, before the first message.
    pub fn greet(&mut self, byte: u8, fd: OwnedFd) {
        self.queued += 1;
        self.output.push_back(Chunk {
            data: vec![byte],
            fds: vec![Rc::new(fd)],
        });
    }

    pub fn push(&mut self, id: u32, opcode: u16, args: &[Arg<u32>]) {
        let mut data = vec![0; 8];
        let mut fds = Vec::new();
        let word = |data: &mut Vec<u8>, value: u32| data.extend_from_slice(&value.to_ne_bytes());
        for arg in args {
            match arg {
                Arg::Word(value) | Arg::New(value) => word(&mut data, *value),
                Arg::Object(id) => word(&mut data, id.unwrap_or(0)),
                Arg::NewAny(name, version, id) => {
                    put_string(&mut data, name);
                    word(&mut data, *version);
                    word(&mut data, *id);
                }
                Arg::Str(None) => word(&mut data, 0),
                Arg::Str(Some(text)) => put_string(&mut data, text),
                Arg::Array(bytes) => {
                    word(&mut data, bytes.len() as u32);
                    put_padded(&mut data, bytes);
                }
                Arg::Fd(fd) => fds.push(fd.clone()),
            }
        }
        data[..4].copy_from_slice(&id.to_ne_bytes());
        let head = (data.len() as u32) << 16 | u32::from(opcode);
        data[4..8].copy_from_slice(&head.to_ne_bytes());

        self.queued += data.len();
        match self.output.back_mut() {
            // Fds may arrive before their message, never after it.
            Some(last) if last.data.len() < 4096 && last.fds.len() + fds.len() <= MAX_FDS => {
                last.data.extend(data);
                last.fds.extend(fds);
            }
            _ => self.output.push_back(Chunk { data, fds }),
        }
    }

    /// Send what the socket takes now. `false` when the other side is gone.
    pub fn flush(&mut self) -> bool {
        while let Some(chunk) = self.output.front_mut() {
            let fds: Vec<BorrowedFd> = chunk.fds.iter().map(|fd| fd.as_fd()).collect();
            let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !fds.is_empty() {
                control.push(SendAncillaryMessage::ScmRights(&fds));
            }
            let sent = sendmsg(
                &self.stream,
                &[IoSlice::new(&chunk.data)],
                &mut control,
                SendFlags::NOSIGNAL,
            );
            match sent {
                Ok(sent) => {
                    chunk.fds.clear();
                    chunk.data.drain(..sent);
                    self.queued -= sent;
                    if chunk.data.is_empty() {
                        self.output.pop_front();
                    }
                }
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => return true,
                Err(_) => return false,
            }
        }
        true
    }
}

/// The request or event `opcode` of `list`, which belongs to `iface`.
pub fn message(
    iface: &Interface,
    list: &'static [MessageDesc],
    opcode: u16,
) -> anyhow::Result<&'static MessageDesc> {
    match list.get(usize::from(opcode)) {
        Some(desc) => Ok(desc),
        None => bail!("{} has no message {opcode}", iface.name),
    }
}

fn put_padded(data: &mut Vec<u8>, bytes: &[u8]) {
    data.extend_from_slice(bytes);
    data.resize(data.len().next_multiple_of(4), 0);
}

fn put_string(data: &mut Vec<u8>, text: &[u8]) {
    data.extend_from_slice(&(text.len() as u32 + 1).to_ne_bytes());
    data.extend_from_slice(text);
    data.push(0);
    data.resize(data.len().next_multiple_of(4), 0);
}

struct Reader<'a>(&'a [u8]);

impl Reader<'_> {
    fn take(&mut self, len: usize) -> anyhow::Result<Vec<u8>> {
        ensure!(self.0.len() >= len, "short message");
        let (head, tail) = self.0.split_at(len);
        self.0 = tail;
        Ok(head.to_vec())
    }

    fn word(&mut self) -> anyhow::Result<u32> {
        let bytes = self.take(4)?;
        Ok(u32::from_ne_bytes(bytes.as_slice().try_into()?))
    }

    fn array(&mut self) -> anyhow::Result<Vec<u8>> {
        let len = self.word()? as usize;
        let mut bytes = self.take(len.next_multiple_of(4))?;
        bytes.truncate(len);
        Ok(bytes)
    }

    /// Without its final nul.
    fn string(&mut self) -> anyhow::Result<Option<Vec<u8>>> {
        let mut bytes = self.array()?;
        Ok(bytes.pop().map(|_| bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_survives_the_trip() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut a, mut b) = (Wire::new(a).unwrap(), Wire::new(b).unwrap());
        let bind = &crate::protocols::registry().requests[0];
        a.push(2, 0, &[Arg::Word(7), Arg::NewAny(b"wl_shm".to_vec(), 1, 9)]);
        assert!(a.flush() && b.read());
        let message = b.next().unwrap().unwrap();
        assert_eq!((message.id, message.opcode), (2, 0));
        let args = b.decode(&message, bind).unwrap();
        assert!(matches!(&args[..], [Arg::Word(7), Arg::NewAny(name, 1, 9)] if name == b"wl_shm"));
        assert!(b.next().unwrap().is_none());
    }

    #[test]
    fn fds_arrive_with_or_before_their_message() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut a, mut b) = (Wire::new(a).unwrap(), Wire::new(b).unwrap());
        let fd = Rc::new(OwnedFd::from(std::fs::File::open("/dev/null").unwrap()));
        let shm = crate::protocols::global(b"wl_shm").unwrap();
        for id in 0..100 {
            a.push(3, 0, &[Arg::New(id), Arg::Fd(fd.clone()), Arg::Word(4096)]);
        }
        assert!(a.flush());
        let mut seen = 0;
        while seen < 100 {
            assert!(b.read());
            while let Some(message) = b.next().unwrap() {
                let args = b.decode(&message, &shm.requests[0]).unwrap();
                assert!(matches!(args[0], Arg::New(id) if id == seen));
                seen += 1;
            }
        }
    }

    #[test]
    fn a_broken_message_is_an_error() {
        let (a, b) = UnixStream::pair().unwrap();
        let (mut a, mut b) = (Wire::new(a).unwrap(), Wire::new(b).unwrap());
        a.push(2, 0, &[Arg::Word(7), Arg::Word(500)]);
        assert!(a.flush() && b.read());
        let message = b.next().unwrap().unwrap();
        assert!(b
            .decode(&message, &crate::protocols::registry().requests[0])
            .is_err());
    }
}
