//! A dedicated pair of pipes keeps cancellation independent of the JS scheduler.
use std::{
    fs::File,
    io::{self, Read, Write},
    os::windows::io::{FromRawHandle, OwnedHandle},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{ChildStdin, ChildStdout},
};
use windows_sys::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};

pub struct RunnerControl {
    input: ChildStdout,
    output: ChildStdin,
    reply: [u8; 8],
    received: usize,
}

impl RunnerControl {
    pub(super) fn pair() -> io::Result<(Self, OwnedHandle, OwnedHandle)> {
        let (host_input, output) = io::pipe()?;
        let (input, host_output) = io::pipe()?;
        let control = Self {
            input: ChildStdout::from_std(std::process::ChildStdout::from(OwnedHandle::from(
                input,
            )))?,
            output: ChildStdin::from_std(std::process::ChildStdin::from(OwnedHandle::from(
                output,
            )))?,
            reply: [0; 8],
            received: 0,
        };
        Ok((control, host_input.into(), host_output.into()))
    }

    pub async fn cancel(&mut self, call: u64) -> io::Result<()> {
        self.output.write_all(&call.to_le_bytes()).await?;
        self.output.flush().await?;
        loop {
            while self.received < self.reply.len() {
                let count = self.input.read(&mut self.reply[self.received..]).await?;
                if count == 0 {
                    return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
                }
                self.received += count;
            }
            self.received = 0;
            if u64::from_le_bytes(self.reply) == call {
                return Ok(());
            }
        }
    }
}

pub struct HostControl {
    input: File,
    output: File,
}

impl HostControl {
    /// # Safety
    /// These must be two distinct, owned pipe handles inherited from the Runner.
    pub unsafe fn inherit(input: usize, output: usize) -> io::Result<Self> {
        if input == 0
            || output == 0
            || input == output
            || input == usize::MAX
            || output == usize::MAX
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Invalid control handles",
            ));
        }
        // SAFETY: The launcher transferred these handles to this process.
        unsafe {
            let input = OwnedHandle::from_raw_handle(input as _);
            let output = OwnedHandle::from_raw_handle(output as _);
            for raw in [&input, &output] {
                use std::os::windows::io::AsRawHandle;
                if SetHandleInformation(raw.as_raw_handle(), HANDLE_FLAG_INHERIT, 0) == 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(Self {
                input: input.into(),
                output: output.into(),
            })
        }
    }

    pub fn receive(&mut self) -> io::Result<u64> {
        let mut request = [0; 8];
        self.input.read_exact(&mut request)?;
        Ok(u64::from_le_bytes(request))
    }

    pub fn acknowledge(&mut self, call: u64) -> io::Result<()> {
        self.output.write_all(&call.to_le_bytes())
    }
}
