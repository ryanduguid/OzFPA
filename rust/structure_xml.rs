//! XLSX details that the value and formula reader does not retain.
//! Keep the original RGB style, sheet scope and what-if table markers.

use std::{collections::HashMap, fs::File, io::BufReader};

use quick_xml::{
    Reader, XmlVersion,
    events::{BytesStart, Event},
};
use zip::ZipArchive;

use crate::{workbook::INPUT_COLOUR, workbook_output::ExportResult};

type Archive<'a> = ZipArchive<BufReader<&'a mut File>>;

#[derive(Default)]
pub(super) struct CellInfo {
    pub input: bool,
    pub table: bool,
    pub array: bool,
}

pub(super) struct Markup {
    pub scopes: Vec<Option<usize>>,
    pub sheets: Vec<Vec<CellInfo>>,
}

fn attribute(tag: &BytesStart<'_>, name: &str) -> ExportResult<Option<String>> {
    tag.try_get_attribute(name)?
        .map(|value| {
            Ok(value
                .normalized_value(XmlVersion::Implicit1_0)?
                .into_owned())
        })
        .transpose()
}

fn scan(
    archive: &mut Archive<'_>,
    part: &str,
    mut visit: impl FnMut(&str, &BytesStart<'_>) -> ExportResult<()>,
) -> ExportResult<()> {
    let mut xml = Reader::from_reader(BufReader::new(archive.by_name(part)?));
    xml.config_mut().expand_empty_elements = true;
    let mut buf = Vec::new();
    let mut parents: Vec<String> = Vec::new();
    let mut depth = 0;
    loop {
        match xml.read_event_into(&mut buf)? {
            Event::Start(tag) => {
                let name = tag.local_name();
                visit(parents[..depth].last().map_or("", String::as_str), &tag)?;
                if depth == parents.len() {
                    parents.push(String::new());
                }
                name.as_ref().clone_into(&mut parents[depth]);
                depth += 1;
            }
            Event::End(_) => {
                depth = depth.checked_sub(1).ok_or("unexpected closing tag")?;
            }
            Event::Eof if depth == 0 => return Ok(()),
            Event::Eof => return Err(format!("incomplete workbook part {part}").into()),
            _ => {}
        }
        buf.clear();
    }
}

fn input_styles(archive: &mut Archive<'_>, part: &str) -> ExportResult<Vec<bool>> {
    let mut fonts = Vec::new();
    let mut styles = Vec::new();
    let blue = format!("{INPUT_COLOUR:06X}");
    scan(archive, part, |parent, tag| {
        match (parent, tag.local_name().as_ref()) {
            ("fonts", "font") => fonts.push(false),
            ("font", "color") => {
                if let Some(font) = fonts.last_mut() {
                    *font = attribute(tag, "rgb")?
                        .is_some_and(|rgb| rgb.to_ascii_uppercase().ends_with(&blue));
                }
            }
            ("cellXfs", "xf") => {
                let index = attribute(tag, "fontId")?
                    .as_deref()
                    .unwrap_or("0")
                    .parse::<usize>()?;
                styles.push(*fonts.get(index).ok_or("invalid workbook font index")?);
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(styles)
}

fn cells(archive: &mut Archive<'_>, part: &str, styles: &[bool]) -> ExportResult<Vec<CellInfo>> {
    let mut cells = Vec::new();
    scan(archive, part, |parent, tag| {
        match (parent, tag.local_name().as_ref()) {
            ("row", "c") => {
                let style = attribute(tag, "s")?
                    .as_deref()
                    .unwrap_or("0")
                    .parse::<usize>()?;
                cells.push(CellInfo {
                    input: *styles.get(style).ok_or("invalid workbook cell style")?,
                    ..CellInfo::default()
                });
            }
            ("c", "f") => {
                let cell = cells.last_mut().ok_or("formula outside worksheet row")?;
                match attribute(tag, "t")?.as_deref() {
                    Some("dataTable") => cell.table = true,
                    Some("array") => cell.array = true,
                    _ => {}
                }
            }
            _ => {}
        }
        Ok(())
    })?;
    Ok(cells)
}

fn relationships(archive: &mut Archive<'_>) -> ExportResult<(HashMap<String, String>, Vec<bool>)> {
    let mut targets = HashMap::new();
    let mut stylesheet = None;
    scan(archive, "xl/_rels/workbook.xml.rels", |_, tag| {
        if tag.local_name().as_ref() == "Relationship" {
            let id = attribute(tag, "Id")?.ok_or("missing relationship id")?;
            let target = attribute(tag, "Target")?.ok_or("missing relationship target")?;
            let part = target
                .strip_prefix('/')
                .map_or_else(|| format!("xl/{target}"), str::to_owned);
            if attribute(tag, "Type")?.is_some_and(|kind| kind.ends_with("/styles")) {
                stylesheet = Some(part.clone());
            }
            if targets.insert(id, part).is_some() {
                return Err("duplicate workbook relationship".into());
            }
        }
        Ok(())
    })?;
    let styles = match stylesheet {
        Some(part) => input_styles(archive, &part)?,
        None => vec![false], // An unstyled workbook has only the default style.
    };
    Ok((targets, styles))
}

fn sheet_id(tag: &BytesStart<'_>) -> ExportResult<String> {
    for attr in tag.attributes() {
        let attr = attr?;
        if attr.key.local_name().as_ref() == "id" {
            return Ok(attr.normalized_value(XmlVersion::Implicit1_0)?.into_owned());
        }
    }
    Err("missing worksheet relationship".into())
}

pub(super) fn read(file: &mut File) -> ExportResult<Markup> {
    let mut archive = ZipArchive::new(BufReader::new(file))?;
    let (targets, styles) = relationships(&mut archive)?;
    let mut parts = Vec::new();
    let mut scopes = Vec::new();
    scan(&mut archive, "xl/workbook.xml", |parent, tag| {
        match (parent, tag.local_name().as_ref()) {
            ("sheets", "sheet") => {
                parts.push(
                    targets
                        .get(&sheet_id(tag)?)
                        .ok_or("unknown worksheet relationship")?,
                );
            }
            ("definedNames", "definedName") => {
                scopes.push(
                    attribute(tag, "localSheetId")?
                        .map(|id| id.parse())
                        .transpose()?,
                );
            }
            _ => {}
        }
        Ok(())
    })?;
    let sheets = parts
        .into_iter()
        .map(|part| cells(&mut archive, part, &styles))
        .collect::<ExportResult<_>>()?;
    Ok(Markup { scopes, sheets })
}
