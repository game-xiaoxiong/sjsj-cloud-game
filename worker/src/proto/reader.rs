//! 公共小端读取器（对齐各模块内私有 `R` 的语义，后续可去重）。
//! 所有多字节为小端；UTF = u16 长度 + 字节。

pub struct Reader<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> Reader<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Self { b, p: 0 }
    }

    pub fn pos(&self) -> usize {
        self.p
    }

    pub fn remain(&self) -> usize {
        self.b.len().saturating_sub(self.p)
    }

    pub fn need(&self, n: usize) -> Result<(), String> {
        if self.b.len() < self.p + n {
            Err(format!("payload 不足 pos={} len={} need={}", self.p, self.b.len(), n))
        } else {
            Ok(())
        }
    }

    pub fn u8(&mut self) -> Result<u8, String> {
        self.need(1)?;
        let v = self.b[self.p];
        self.p += 1;
        Ok(v)
    }

    pub fn i8(&mut self) -> Result<i8, String> {
        Ok(self.u8()? as i8)
    }

    pub fn u16(&mut self) -> Result<u16, String> {
        self.need(2)?;
        let v = u16::from_le_bytes(self.b[self.p..self.p + 2].try_into().unwrap());
        self.p += 2;
        Ok(v)
    }

    pub fn i16(&mut self) -> Result<i16, String> {
        Ok(self.u16()? as i16)
    }

    pub fn u32(&mut self) -> Result<u32, String> {
        self.need(4)?;
        let v = u32::from_le_bytes(self.b[self.p..self.p + 4].try_into().unwrap());
        self.p += 4;
        Ok(v)
    }

    pub fn i32(&mut self) -> Result<i32, String> {
        Ok(self.u32()? as i32)
    }

    pub fn boolean(&mut self) -> Result<bool, String> {
        Ok(self.u8()? != 0)
    }

    pub fn utf(&mut self) -> Result<String, String> {
        let n = self.u16()? as usize;
        self.need(n)?;
        let s = String::from_utf8_lossy(&self.b[self.p..self.p + n]).into_owned();
        self.p += n;
        Ok(s)
    }

    pub fn skip(&mut self, n: usize) -> Result<(), String> {
        self.need(n)?;
        self.p += n;
        Ok(())
    }

    /// 读取剩余全部字节。
    pub fn rest(&mut self) -> Result<&'a [u8], String> {
        self.need(self.remain())?;
        let s = &self.b[self.p..];
        self.p = self.b.len();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_le_and_utf() {
        let mut buf = Vec::new();
        buf.extend(0x11u8.to_le_bytes());
        buf.extend(0x2233u16.to_le_bytes());
        buf.extend(0x4455_6677u32.to_le_bytes());
        let s = "远航";
        buf.extend((s.len() as u16).to_le_bytes());
        buf.extend(s.as_bytes());

        let mut r = Reader::new(&buf);
        assert_eq!(r.u8().unwrap(), 0x11);
        assert_eq!(r.u16().unwrap(), 0x2233);
        assert_eq!(r.u32().unwrap(), 0x4455_6677);
        assert_eq!(r.utf().unwrap(), s);
        assert_eq!(r.remain(), 0);
    }

    #[test]
    fn bounds_checked() {
        let mut r = Reader::new(&[1, 2, 3]);
        assert!(r.i32().is_err());
        r.u16().unwrap();
        assert!(r.u16().is_err());
    }
}
