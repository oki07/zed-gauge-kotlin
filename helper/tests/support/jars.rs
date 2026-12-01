//! Class files and JARs written for tests: classes with `@Step` methods, as
//! a compiler writes them, and the JARs that hold them.

#![allow(dead_code)]

use std::fs;
use std::io::Write;
use std::path::Path;

/// A class `name` (with slashes) compiled from `source_file`, with
/// `methods`: each with its `@Step` texts (none for a method without the
/// annotation) and the line its code starts on.
pub fn class(name: &str, source_file: &str, methods: &[(&str, &[&str], u16)]) -> Vec<u8> {
    let mut pool: Vec<Vec<u8>> = Vec::new();
    let utf8 = |pool: &mut Vec<Vec<u8>>, text: &str| -> u16 {
        let mut entry = vec![1];
        entry.extend((text.len() as u16).to_be_bytes());
        entry.extend(text.as_bytes());
        pool.push(entry);
        pool.len() as u16
    };
    let class_of = |pool: &mut Vec<Vec<u8>>, name: u16| -> u16 {
        pool.push([vec![7], name.to_be_bytes().to_vec()].concat());
        pool.len() as u16
    };
    let this_name = utf8(&mut pool, name);
    let this = class_of(&mut pool, this_name);
    let object = utf8(&mut pool, "java/lang/Object");
    let superclass = class_of(&mut pool, object);
    let step = utf8(&mut pool, "Lcom/thoughtworks/gauge/Step;");
    let value = utf8(&mut pool, "value");
    let annotations = utf8(&mut pool, "RuntimeVisibleAnnotations");
    let code = utf8(&mut pool, "Code");
    let lines = utf8(&mut pool, "LineNumberTable");
    let source = utf8(&mut pool, "SourceFile");
    let source_name = utf8(&mut pool, source_file);
    let descriptor = utf8(&mut pool, "()V");
    let mut body = Vec::new();
    body.extend(1u16.to_be_bytes()); // public
    body.extend(this.to_be_bytes());
    body.extend(superclass.to_be_bytes());
    body.extend(0u16.to_be_bytes()); // interfaces
    body.extend(0u16.to_be_bytes()); // fields
    body.extend((methods.len() as u16).to_be_bytes());
    for (method, texts, line) in methods {
        let method_name = utf8(&mut pool, method);
        let indexes: Vec<u16> = texts.iter().map(|text| utf8(&mut pool, text)).collect();
        body.extend(1u16.to_be_bytes());
        body.extend(method_name.to_be_bytes());
        body.extend(descriptor.to_be_bytes());
        let mut attributes = Vec::new();
        // Code: one `return`, on `line`.
        let mut table = Vec::new();
        table.extend(1u16.to_be_bytes());
        table.extend(0u16.to_be_bytes());
        table.extend(line.to_be_bytes());
        let mut code_body = Vec::new();
        code_body.extend(0u16.to_be_bytes());
        code_body.extend(1u16.to_be_bytes());
        code_body.extend(1u32.to_be_bytes());
        code_body.push(0xB1);
        code_body.extend(0u16.to_be_bytes());
        code_body.extend(1u16.to_be_bytes());
        code_body.extend(lines.to_be_bytes());
        code_body.extend((table.len() as u32).to_be_bytes());
        code_body.extend(table);
        attributes.push((code, code_body));
        if !texts.is_empty() {
            let mut annotation = Vec::new();
            annotation.extend(1u16.to_be_bytes());
            annotation.extend(step.to_be_bytes());
            annotation.extend(1u16.to_be_bytes());
            annotation.extend(value.to_be_bytes());
            annotation.push(b'[');
            annotation.extend((indexes.len() as u16).to_be_bytes());
            for index in indexes {
                annotation.push(b's');
                annotation.extend(index.to_be_bytes());
            }
            attributes.push((annotations, annotation));
        }
        body.extend((attributes.len() as u16).to_be_bytes());
        for (name, attribute) in attributes {
            body.extend(name.to_be_bytes());
            body.extend((attribute.len() as u32).to_be_bytes());
            body.extend(attribute);
        }
    }
    body.extend(1u16.to_be_bytes());
    body.extend(source.to_be_bytes());
    body.extend(2u32.to_be_bytes());
    body.extend(source_name.to_be_bytes());
    let mut class = Vec::new();
    class.extend(0xCAFE_BABE_u32.to_be_bytes());
    class.extend(0u16.to_be_bytes());
    class.extend(61u16.to_be_bytes());
    class.extend((pool.len() as u16 + 1).to_be_bytes());
    for entry in pool {
        class.extend(entry);
    }
    class.extend(body);
    class
}

/// Writes a JAR at `path` that holds `entries`, by name.
pub fn jar(path: &Path, entries: &[(&str, &[u8])]) {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder).unwrap();
    }
    let mut jar = zip::ZipWriter::new(fs::File::create(path).unwrap());
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in entries {
        jar.start_file(*name, options).unwrap();
        jar.write_all(bytes).unwrap();
    }
    jar.finish().unwrap();
}
