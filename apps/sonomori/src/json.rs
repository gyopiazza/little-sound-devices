//! A small JSON reader for the pattern file and the saved click overlay.
//!
//! The two files have different shapes. This module only walks tokens.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Error;

pub struct Cursor<'a> {
    bytes: &'a [u8],
    index: usize,
}

impl<'a> Cursor<'a> {
    pub fn new(text: &'a str) -> Self {
        let bytes = text.as_bytes();
        let index = if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
            3
        } else {
            0
        };
        Self { bytes, index }
    }

    pub fn finish(&mut self) -> Result<(), Error> {
        self.skip_ws();
        if self.index == self.bytes.len() {
            Ok(())
        } else {
            Err(Error)
        }
    }

    pub fn expect(&mut self, byte: u8) -> Result<(), Error> {
        self.skip_ws();
        if self.peek() == Some(byte) {
            self.index += 1;
            Ok(())
        } else {
            Err(Error)
        }
    }

    pub fn object(
        &mut self,
        mut on_key: impl FnMut(&mut Self, &str) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.skip_ws();
        if self.peek() == Some(b'}') {
            return Ok(());
        }
        loop {
            let key = self.string()?;
            self.expect(b':')?;
            on_key(self, &key)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.index += 1;
                    self.skip_ws();
                    if self.peek() == Some(b'}') {
                        return Err(Error);
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    pub fn array(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.skip_ws();
        if self.peek() == Some(b']') {
            return Ok(());
        }
        loop {
            item(self)?;
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.index += 1;
                    self.skip_ws();
                    if self.peek() == Some(b']') {
                        return Err(Error);
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    pub fn string(&mut self) -> Result<String, Error> {
        self.expect(b'"')?;
        let mut out = String::new();
        loop {
            let byte = self.peek().ok_or(Error)?;
            self.index += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escaped = self.peek().ok_or(Error)?;
                    self.index += 1;
                    match escaped {
                        b'"' | b'\\' | b'/' => out.push(escaped as char),
                        b'n' => out.push('\n'),
                        b't' => out.push('\t'),
                        _ => return Err(Error),
                    }
                }
                byte if byte < 0x20 => return Err(Error),
                byte => {
                    // Keys and labels are ASCII. Anything else is not our file.
                    if !byte.is_ascii() {
                        return Err(Error);
                    }
                    out.push(byte as char);
                }
            }
        }
    }

    pub fn number(&mut self) -> Result<f32, Error> {
        self.skip_ws();
        let start = self.index;
        if self.peek() == Some(b'-') {
            self.index += 1;
        }
        let mut digits = false;
        while matches!(self.peek(), Some(b'0'..=b'9')) {
            digits = true;
            self.index += 1;
        }
        if self.peek() == Some(b'.') {
            self.index += 1;
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                digits = true;
                self.index += 1;
            }
        }
        if !digits {
            return Err(Error);
        }
        let text = std::str::from_utf8(&self.bytes[start..self.index]).map_err(|_| Error)?;
        let value = text.parse::<f32>().map_err(|_| Error)?;
        if value.is_finite() {
            Ok(value)
        } else {
            Err(Error)
        }
    }

    pub fn integer(&mut self) -> Result<i64, Error> {
        let value = self.number()?;
        if (value - value.round()).abs() > 0.001
            || value < i64::MIN as f32
            || value > i64::MAX as f32
        {
            return Err(Error);
        }
        Ok(value.round() as i64)
    }

    pub fn number_array(&mut self) -> Result<Vec<f32>, Error> {
        self.expect(b'[')?;
        let mut values = Vec::new();
        self.array(|cursor| {
            values.push(cursor.number()?);
            Ok(())
        })?;
        self.expect(b']')?;
        Ok(values)
    }

    pub fn bool(&mut self) -> Result<bool, Error> {
        self.skip_ws();
        match self.peek() {
            Some(b't') => {
                self.expect_literal(b"true")?;
                Ok(true)
            }
            Some(b'f') => {
                self.expect_literal(b"false")?;
                Ok(false)
            }
            _ => Err(Error),
        }
    }

    pub fn skip_value(&mut self) -> Result<(), Error> {
        self.skip_ws();
        match self.peek() {
            Some(b'"') => {
                self.string()?;
                Ok(())
            }
            Some(b'{') => {
                self.index += 1;
                self.object(|cursor, _| cursor.skip_value())?;
                self.expect(b'}')
            }
            Some(b'[') => {
                self.index += 1;
                self.array(|cursor| cursor.skip_value())?;
                self.expect(b']')
            }
            Some(b't') => self.expect_literal(b"true"),
            Some(b'f') => self.expect_literal(b"false"),
            Some(b'n') => self.expect_literal(b"null"),
            Some(b'-' | b'0'..=b'9') => {
                self.number()?;
                Ok(())
            }
            _ => Err(Error),
        }
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            self.index += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }

    fn expect_literal(&mut self, literal: &[u8]) -> Result<(), Error> {
        if self.bytes[self.index..].starts_with(literal) {
            self.index += literal.len();
            Ok(())
        } else {
            Err(Error)
        }
    }
}

/// A velocity in `0..=1`, trimmed so a saved grid stays readable.
pub fn format_velocity(velocity: f32) -> String {
    let velocity = if velocity.is_finite() {
        velocity.clamp(0.0, 1.0)
    } else {
        0.0
    };
    format_number(velocity)
}

/// Up to four decimal places, with trailing zeros removed.
pub fn format_number(value: f32) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    let scaled = (value * 10000.0).round();
    if !scaled.is_finite() {
        return "0".to_string();
    }
    let scaled = scaled as i64;
    let negative = scaled < 0;
    let scaled = scaled.abs();
    let whole = scaled / 10000;
    let frac = scaled % 10000;
    let mut text = if frac == 0 {
        whole.to_string()
    } else {
        let mut text = format!("{whole}.{frac:04}");
        while text.ends_with('0') {
            text.pop();
        }
        text
    };
    if negative {
        text.insert(0, '-');
    }
    text
}
