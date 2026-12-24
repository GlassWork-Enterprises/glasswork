//! Wait for either terminal I/O or a session close. On Linux a full PTY
//! input queue can keep a blocking write asleep even after the shell exits.

use portable_pty::MasterPty;
use rustix::event::{poll, PollFd, PollFlags};
use rustix::io::Errno;
use std::io::{self, Read, Write};
use std::os::fd::{BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

#[derive(Clone)]
pub(super) struct TerminalIo {
    terminal: Arc<OwnedFd>,
    closed: Arc<UnixStream>,
}

impl TerminalIo {
    pub fn open(master: &dyn MasterPty) -> io::Result<(Self, UnixStream)> {
        let raw = master
            .as_raw_fd()
            .ok_or_else(|| io::Error::other("missing PTY descriptor"))?;
        // SAFETY: master owns this descriptor throughout the duplication.
        let fd = unsafe { BorrowedFd::borrow_raw(raw) }.try_clone_to_owned()?;
        rustix::io::ioctl_fionbio(&fd, true)?;
        let (closed, cancel) = UnixStream::pair()?;
        Ok((
            Self {
                terminal: Arc::new(fd),
                closed: Arc::new(closed),
            },
            cancel,
        ))
    }

    fn ready_io(
        &self,
        event: PollFlags,
        mut operation: impl FnMut(&OwnedFd) -> rustix::io::Result<usize>,
    ) -> rustix::io::Result<usize> {
        let mut fds = [
            PollFd::new(&*self.closed, PollFlags::IN),
            PollFd::new(&*self.terminal, event),
        ];
        loop {
            match poll(&mut fds, None) {
                Err(Errno::INTR) => continue,
                result => {
                    result?;
                }
            }
            if !fds[0].revents().is_empty() {
                return Err(Errno::PIPE);
            }
            match operation(&self.terminal) {
                Err(Errno::INTR | Errno::AGAIN) => continue,
                result => return result,
            }
        }
    }
}

impl Read for TerminalIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.ready_io(PollFlags::IN, |fd| rustix::io::read(fd, &mut *buf)) {
            // A hung-up Unix PTY reports EIO or EOF, depending on the OS.
            Err(Errno::PIPE | Errno::IO) => Ok(0),
            result => Ok(result?),
        }
    }
}

impl Write for TerminalIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        Ok(self.ready_io(PollFlags::OUT, |fd| rustix::io::write(fd, buf))?)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(()) // The descriptor is unbuffered.
    }
}
