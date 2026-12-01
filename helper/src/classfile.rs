//! The `@Step` methods of a compiled class: what a step library on the
//! project's classpath implements.
//!
//! A class file holds the annotation's texts as the compiler resolved them
//! (constants included) when the annotation is kept for run time, as Gauge's
//! `@Step` is. Only what Gauge needs to know a step is read: the class's
//! name and source file, and each annotated method's texts and first line.

use std::fmt;

/// Gauge's `@Step`, as a class file names its type.
const STEP: &str = "Lcom/thoughtworks/gauge/Step;";

/// The class file's magic number.
const MAGIC: u32 = 0xCAFE_BABE;

pub struct Class {
    /// The class's name with dots, such as `com.example.Steps`.
    pub name: String,
    /// The name of the file it was compiled from, such as `Steps.kt`.
    pub source_file: Option<String>,
    pub steps: Vec<StepMethod>,
}

pub struct StepMethod {
    pub name: String,
    /// The annotation's texts, more than one for aliases.
    pub texts: Vec<String>,
    /// The first line of the method's code in its source, from 1, when the
    /// class was compiled with line numbers.
    pub line: Option<u32>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Error(String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Error {}

/// Whether `bytes` may be a class with a `@Step` method: they name the
/// annotation. Most classes of a classpath do not, and are not read.
pub fn may_have_steps(bytes: &[u8]) -> bool {
    bytes
        .windows(STEP.len())
        .any(|window| window == STEP.as_bytes())
}

/// Reads the class in `bytes`.
pub fn read(bytes: &[u8]) -> Result<Class, Error> {
    let mut input = Input { bytes, at: 0 };
    if input.u4()? != MAGIC {
        return Err(Error("not a class file".into()));
    }
    input.skip(4)?; // minor and major version
    let pool = Pool::read(&mut input)?;
    input.skip(2)?; // access flags
    let name = pool.class_name(input.u2()?)?.replace('/', ".");
    input.skip(2)?; // super class
    let interfaces = input.u2()?;
    input.skip(2 * usize::from(interfaces))?;
    for _ in 0..input.u2()? {
        // A field: access flags, name, descriptor, attributes.
        input.skip(6)?;
        skip_attributes(&mut input)?;
    }
    let mut steps = Vec::new();
    for _ in 0..input.u2()? {
        input.skip(2)?; // access flags
        let method = pool.utf8(input.u2()?)?;
        input.skip(2)?; // descriptor
        let mut texts = Vec::new();
        let mut line = None;
        for _ in 0..input.u2()? {
            let (attribute, mut body) = attribute(&mut input, &pool)?;
            match attribute.as_str() {
                "RuntimeVisibleAnnotations" => texts.extend(step_texts(&mut body, &pool)?),
                "Code" => line = first_line(&mut body, &pool)?,
                _ => {}
            }
        }
        if !texts.is_empty() {
            steps.push(StepMethod {
                name: method,
                texts,
                line,
            });
        }
    }
    let mut source_file = None;
    for _ in 0..input.u2()? {
        let (attribute, mut body) = attribute(&mut input, &pool)?;
        if attribute == "SourceFile" {
            source_file = Some(pool.utf8(body.u2()?)?);
        }
    }
    Ok(Class {
        name,
        source_file,
        steps,
    })
}

struct Input<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Input<'a> {
    fn take(&mut self, count: usize) -> Result<&'a [u8], Error> {
        let end = self
            .at
            .checked_add(count)
            .filter(|&end| end <= self.bytes.len())
            .ok_or_else(|| Error("the class file ends too early".into()))?;
        let taken = &self.bytes[self.at..end];
        self.at = end;
        Ok(taken)
    }

    fn skip(&mut self, count: usize) -> Result<(), Error> {
        self.take(count).map(|_| ())
    }

    fn u1(&mut self) -> Result<u8, Error> {
        Ok(self.take(1)?[0])
    }

    fn u2(&mut self) -> Result<u16, Error> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u4(&mut self) -> Result<u32, Error> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }
}

/// The constant pool: what is kept of it is its texts and class names.
struct Pool {
    entries: Vec<Constant>,
}

enum Constant {
    Utf8(String),
    Class(u16),
    Other,
}

impl Pool {
    fn read(input: &mut Input) -> Result<Pool, Error> {
        let count = input.u2()?;
        // Entries are numbered from 1; a long or a double takes two.
        let mut entries = vec![Constant::Other];
        while entries.len() < usize::from(count) {
            let tag = input.u1()?;
            let constant = match tag {
                1 => {
                    let length = input.u2()?;
                    Constant::Utf8(modified_utf8(input.take(usize::from(length))?))
                }
                7 => Constant::Class(input.u2()?),
                3 | 4 => {
                    input.skip(4)?;
                    Constant::Other
                }
                5 | 6 => {
                    input.skip(8)?;
                    entries.push(Constant::Other);
                    Constant::Other
                }
                8 | 16 | 19 | 20 => {
                    input.skip(2)?;
                    Constant::Other
                }
                15 => {
                    input.skip(3)?;
                    Constant::Other
                }
                9..=12 | 17 | 18 => {
                    input.skip(4)?;
                    Constant::Other
                }
                _ => return Err(Error(format!("unknown constant tag {tag}"))),
            };
            entries.push(constant);
        }
        Ok(Pool { entries })
    }

    fn utf8(&self, index: u16) -> Result<String, Error> {
        match self.entries.get(usize::from(index)) {
            Some(Constant::Utf8(text)) => Ok(text.clone()),
            _ => Err(Error(format!("constant {index} is not a text"))),
        }
    }

    fn class_name(&self, index: u16) -> Result<String, Error> {
        match self.entries.get(usize::from(index)) {
            Some(Constant::Class(name)) => self.utf8(*name),
            _ => Err(Error(format!("constant {index} is not a class"))),
        }
    }
}

/// Java's modified UTF-8, in which a class file holds its texts: a
/// character beyond the 16-bit range is two surrogates of three bytes each,
/// and NUL is two bytes.
fn modified_utf8(bytes: &[u8]) -> String {
    let mut units = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let byte = u16::from(bytes[i]);
        let next = |n: usize| bytes.get(i + n).map_or(0, |&b| u16::from(b) & 0x3F);
        if byte < 0x80 {
            units.push(byte);
            i += 1;
        } else if byte & 0xE0 == 0xC0 {
            units.push(((byte & 0x1F) << 6) | next(1));
            i += 2;
        } else {
            units.push(((byte & 0x0F) << 12) | (next(1) << 6) | next(2));
            i += 3;
        }
    }
    String::from_utf16_lossy(&units)
}

fn skip_attributes(input: &mut Input) -> Result<(), Error> {
    for _ in 0..input.u2()? {
        input.skip(2)?;
        let length = input.u4()?;
        input.skip(length as usize)?;
    }
    Ok(())
}

/// One attribute: its name, and its body to read.
fn attribute<'a>(input: &mut Input<'a>, pool: &Pool) -> Result<(String, Input<'a>), Error> {
    let name = pool.utf8(input.u2()?)?;
    let length = input.u4()?;
    let bytes = input.take(length as usize)?;
    Ok((name, Input { bytes, at: 0 }))
}

/// The texts of the `@Step` among a method's annotations.
fn step_texts(input: &mut Input, pool: &Pool) -> Result<Vec<String>, Error> {
    let mut texts = Vec::new();
    for _ in 0..input.u2()? {
        let kind = pool.utf8(input.u2()?)?;
        for _ in 0..input.u2()? {
            let element = pool.utf8(input.u2()?)?;
            let value = element_value(input, pool)?;
            if kind == STEP && element == "value" {
                texts.extend(value);
            }
        }
    }
    Ok(texts)
}

/// An annotation element's value: the texts it holds, if it is a text or an
/// array of texts.
fn element_value(input: &mut Input, pool: &Pool) -> Result<Vec<String>, Error> {
    let tag = input.u1()?;
    match tag {
        b's' => Ok(vec![pool.utf8(input.u2()?)?]),
        b'B' | b'C' | b'D' | b'F' | b'I' | b'J' | b'S' | b'Z' | b'c' => {
            input.skip(2)?;
            Ok(Vec::new())
        }
        b'e' => {
            input.skip(4)?;
            Ok(Vec::new())
        }
        b'@' => {
            input.skip(2)?;
            for _ in 0..input.u2()? {
                input.skip(2)?;
                element_value(input, pool)?;
            }
            Ok(Vec::new())
        }
        b'[' => {
            let mut texts = Vec::new();
            for _ in 0..input.u2()? {
                texts.extend(element_value(input, pool)?);
            }
            Ok(texts)
        }
        _ => Err(Error(format!("unknown annotation value tag {tag}"))),
    }
}

/// The smallest line of a method's `Code` attribute's line number table.
fn first_line(input: &mut Input, pool: &Pool) -> Result<Option<u32>, Error> {
    input.skip(4)?; // max stack and max locals
    let code = input.u4()?;
    input.skip(code as usize)?;
    let exceptions = input.u2()?;
    input.skip(8 * usize::from(exceptions))?;
    let mut line = None;
    for _ in 0..input.u2()? {
        let (attribute, mut body) = attribute(input, pool)?;
        if attribute == "LineNumberTable" {
            for _ in 0..body.u2()? {
                body.skip(2)?;
                let number = u32::from(body.u2()?);
                line = Some(line.map_or(number, |line: u32| line.min(number)));
            }
        }
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_step_methods_with_their_texts_and_first_lines() {
        let bytes = crate::jars::class(
            "com/example/Steps",
            "Steps.kt",
            &[
                ("<init>", &[], 3),
                ("greet", &["Greet <name>", "Hello <name>"], 9),
                ("once", &["Once"], 14),
            ],
        );
        assert!(may_have_steps(&bytes));
        let class = read(&bytes).unwrap();
        assert_eq!(class.name, "com.example.Steps");
        assert_eq!(class.source_file.as_deref(), Some("Steps.kt"));
        let steps: Vec<_> = class
            .steps
            .iter()
            .map(|step| (step.name.as_str(), step.texts.clone(), step.line))
            .collect();
        assert_eq!(
            steps,
            vec![
                (
                    "greet",
                    vec!["Greet <name>".to_string(), "Hello <name>".to_string()],
                    Some(9)
                ),
                ("once", vec!["Once".to_string()], Some(14)),
            ]
        );
    }

    #[test]
    fn a_class_without_steps_is_passed_over() {
        let bytes = crate::jars::class("Plain", "Plain.java", &[("run", &[], 1)]);
        assert!(read(&bytes).unwrap().steps.is_empty());
        assert!(!may_have_steps(b"\xCA\xFE\xBA\xBE plain bytes"));
    }

    #[test]
    fn texts_are_read_as_modified_utf8() {
        // U+1F600 as two surrogates of three bytes each, and NUL as two.
        let bytes = [
            0xED, 0xA0, 0xBD, 0xED, 0xB8, 0x80, b' ', 0xC0, 0x80, 0xC3, 0xA9,
        ];
        assert_eq!(modified_utf8(&bytes), "\u{1F600} \0\u{E9}");
    }

    #[test]
    fn a_broken_class_file_is_an_error() {
        assert_eq!(
            read(b"PK\x03\x04").err(),
            Some(Error("not a class file".into()))
        );
        let bytes = crate::jars::class("Steps", "Steps.kt", &[("once", &["Once"], 1)]);
        assert_eq!(
            read(&bytes[..bytes.len() - 3]).err(),
            Some(Error("the class file ends too early".into()))
        );
    }
}
