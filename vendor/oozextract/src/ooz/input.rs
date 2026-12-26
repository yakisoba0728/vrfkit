use crate::ooz::error::{Res, ResultBuilder};
use std::io::Read;

pub trait Input<S: AsRef<[u8]>> {
    async fn read_to(&mut self, buf: &mut [u8]) -> Res<()>;
    async fn read_slice(&mut self, buf: &mut bytes::BytesMut, len: usize) -> Res<S>;
    async fn read_array<const N: usize>(&mut self, to_read: usize) -> Res<[u8; N]> {
        let mut buf = [0; N];
        self.read_to(&mut buf[N - to_read..]).await?;
        Ok(buf)
    }
}

impl<R: Read> Input<bytes::BytesMut> for R {
    async fn read_to(&mut self, buf: &mut [u8]) -> Res<()> {
        Ok(self.read_exact(buf)?)
    }

    async fn read_slice(&mut self, buf: &mut bytes::BytesMut, len: usize) -> Res<bytes::BytesMut> {
        if buf.len() < len {
            buf.resize(len, 0);
        }
        let mut slice = buf.split_to(len);
        self.read_exact(slice.as_mut())?;
        Ok(slice)
    }
}

pub(crate) struct Slice<'a> {
    pub(crate) buf: &'a [u8],
    pub(crate) pos: usize,
}

impl<'a> Input<&'a [u8]> for Slice<'a> {
    async fn read_to(&mut self, buf: &mut [u8]) -> Res<()> {
        buf.copy_from_slice(self.buf.get(self.pos..self.pos + buf.len()).msg_of(&(
            self.pos,
            self.buf,
            buf.len(),
        ))?);
        self.pos += buf.len();
        Ok(())
    }

    async fn read_slice(&mut self, _: &mut bytes::BytesMut, len: usize) -> Res<&'a [u8]> {
        let slice = self
            .buf
            .get(self.pos..self.pos + len)
            .msg_of(&(self.pos, self.buf, len))?;
        self.pos += len;
        Ok(slice)
    }
}
