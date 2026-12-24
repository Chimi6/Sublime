//! What documents and spreadsheets hold that their target cannot: small
//! files with each such thing, and every line that is said of them, for
//! each family of targets. The rule is in `DOCS/CONTRIBUTING.md`, What to
//! report.
#![cfg(not(feature = "trimmed"))]

use std::io::Cursor;

use sublime::converter::{ConvertOptions, Input, MemoryParts};
use sublime::event::{CollectingSink, Context, Event};
use sublime::format::Images;
use sublime::io::zip::ZipWriter;

/// One pair's output (its parts joined) and what it said, in order.
fn convert(from: &str, to: &str, input: &[u8]) -> (Vec<u8>, Vec<String>) {
    convert_with(from, to, input, &ConvertOptions::default())
}

fn convert_with(
    from: &str,
    to: &str,
    input: &[u8],
    options: &ConvertOptions,
) -> (Vec<u8>, Vec<String>) {
    let entry = sublime::registry::all_converters()
        .iter()
        .find(|entry| entry.from.id == from && entry.to.id == to)
        .unwrap_or_else(|| panic!("{from} -> {to} is one pair"));
    let mut sink = CollectingSink::new();
    let mut context = Context::new(&mut sink, options);
    let mut cursor = Cursor::new(input.to_vec());
    let mut parts = MemoryParts::default();
    entry
        .converter
        .convert_parts(Input::Rewindable(&mut cursor), &mut parts, &mut context)
        .unwrap_or_else(|error| panic!("{from} -> {to}: {error}"));
    let said = sink.events().iter().filter_map(|event| match event {
        Event::LossDetected { description, .. } => Some(format!("loss: {description}")),
        Event::Warning { message } => Some(format!("warning: {message}")),
        _ => None,
    });
    let output = parts.parts.into_iter().flat_map(|(_, bytes)| bytes);
    (output.collect(), said.collect())
}

fn said(from: &str, to: &str, input: &[u8]) -> Vec<String> {
    convert(from, to, input).1
}

fn text(from: &str, to: &str, input: &[u8]) -> String {
    String::from_utf8(convert(from, to, input).0).expect("text")
}

fn package(files: &[(&str, &str)]) -> Vec<u8> {
    let mut zip = ZipWriter::new(Vec::new());
    for (name, content) in files {
        zip.add(name, content.as_bytes()).expect("adds");
    }
    zip.finish().expect("finishes")
}

const NONE: [&str; 0] = [];

/// A Word document of `body`, with a header (`rId1`), a page-number
/// footer (`rId2`), pictures (`rId3`, `rId4`), a diagram (`rId5`) and a
/// comment (0).
fn word(body: &str) -> Vec<u8> {
    let namespaces = r#"xmlns:w="w" xmlns:r="r" xmlns:m="m" xmlns:wp="wp" xmlns:a="a" xmlns:pic="pic" xmlns:wps="wps" xmlns:v="v" xmlns:o="o" xmlns:dgm="dgm""#;
    let part = |root: &str, inner: &str| format!("<w:{root} {namespaces}>{inner}</w:{root}>");
    package(&[
        (
            "word/document.xml",
            &part("document", &format!("<w:body>{body}</w:body>")),
        ),
        (
            "word/_rels/document.xml.rels",
            r#"<Relationships>
            <Relationship Id="rId1" Type="t/header" Target="header1.xml"/>
            <Relationship Id="rId2" Type="t/footer" Target="footer1.xml"/>
            <Relationship Id="rId3" Type="t/image" Target="media/image1.png"/>
            <Relationship Id="rId4" Type="t/image" Target="media/image2.emf"/>
            <Relationship Id="rId5" Type="t/diagramData" Target="diagrams/data1.xml"/>
            </Relationships>"#,
        ),
        (
            "word/header1.xml",
            &part("hdr", "<w:p><w:r><w:t>Confidential</w:t></w:r></w:p>"),
        ),
        (
            "word/footer1.xml",
            &part(
                "ftr",
                r#"<w:p><w:fldSimple w:instr=" PAGE "><w:r><w:t>1</w:t></w:r></w:fldSimple></w:p>"#,
            ),
        ),
        (
            "word/comments.xml",
            &part(
                "comments",
                r#"<w:comment w:id="0" w:author="Ann"><w:p><w:r><w:t>Really?</w:t></w:r></w:p></w:comment>"#,
            ),
        ),
        ("word/media/image1.png", "png"),
        ("word/media/image2.emf", "emf"),
        (
            "word/diagrams/data1.xml",
            r#"<dgm:dataModel xmlns:dgm="d" xmlns:a="a"><a:p><a:r><a:t>Plan</a:t></a:r></a:p><a:p><a:r><a:t>Do</a:t></a:r></a:p></dgm:dataModel>"#,
        ),
    ])
}

fn picture(id: &str) -> String {
    format!(
        r#"<w:p><w:r><w:drawing><wp:inline><wp:extent cx="127000" cy="127000"/><a:graphic><pic:pic><a:blip r:embed="{id}"/></pic:pic></a:graphic></wp:inline></w:drawing></w:r></w:p>"#
    )
}

fn shape(inner: &str) -> String {
    format!(
        r#"<w:p><w:r><w:drawing><wp:anchor><wp:extent cx="127000" cy="127000"/><a:graphic><wps:wsp><wps:spPr><a:solidFill><a:srgbClr val="FF0000"/></a:solidFill></wps:spPr>{inner}</wps:wsp></a:graphic></wp:anchor></w:drawing></w:r></w:p>"#
    )
}

/// A document with everything the reader meets, once or twice each.
fn everything_in_word() -> Vec<u8> {
    let mut body = String::from(
        r#"<w:p><w:r><w:t xml:space="preserve">Kept </w:t></w:r><w:del w:author="Ann"><w:r><w:delText>gone </w:delText></w:r><w:r><w:delText>too </w:delText></w:r></w:del><w:r><w:t>and </w:t></w:r><w:ins w:author="Ann"><w:r><w:t>added</w:t></w:r></w:ins></w:p>
        <w:p><w:moveFrom w:author="Ann"><w:r><w:t>moved</w:t></w:r></w:moveFrom></w:p>
        <w:p><w:r><w:rPr><w:vanish/></w:rPr><w:t>hidden</w:t></w:r><w:r><w:rPr><w:highlight w:val="yellow"/></w:rPr><w:t>marked</w:t></w:r></w:p>
        <w:p><w:commentRangeStart w:id="0"/><w:r><w:t>claim</w:t></w:r><w:commentRangeEnd w:id="0"/></w:p>
        <w:p><m:oMath><m:r><m:t>E=mc2</m:t></m:r></m:oMath></w:p>
        <w:p><w:r><w:fldChar w:fldCharType="begin"><w:ffData><w:ddList><w:result w:val="1"/><w:listEntry w:val="Red"/><w:listEntry w:val="Blue"/></w:ddList></w:ffData></w:fldChar></w:r></w:p>
        <w:p><w:r><w:object><v:shape style="width:10pt;height:10pt"><v:imagedata r:id="rId3"/></v:shape><o:OLEObject ProgID="Excel.Sheet"/></w:object></w:r></w:p>
        <w:p><w:r><w:drawing><wp:inline><wp:extent cx="1" cy="1"/><a:graphic><dgm:relIds r:dm="rId5"/></a:graphic></wp:inline></w:drawing></w:r></w:p>"#,
    );
    body.push_str(&picture("rId4"));
    body.push_str(&picture("rId99"));
    body.push_str(&shape(
        "<wps:txbx><w:txbxContent><w:p><w:r><w:t>Boxed</w:t></w:r></w:p></w:txbxContent></wps:txbx>",
    ));
    body.push_str(&shape(""));
    body.push_str(r#"<w:sectPr><w:headerReference w:type="default" r:id="rId1"/><w:footerReference w:type="default" r:id="rId2"/></w:sectPr>"#);
    word(&body)
}

/// Said whatever the target: the model has no place for these.
const WORD_LOSSES: [&str; 2] = [
    "loss: 1 diagram was left out, but its text is kept",
    "loss: 1 embedded object was left out, but for any picture of it",
];
const WORD_WARNINGS: [&str; 2] = [
    "warning: 1 equation is written as plain text",
    "warning: 1 form field is written as plain text",
];

#[test]
fn word_into_text_formats() {
    let document = everything_in_word();
    let start = [
        "loss: 2 tracked deletions were applied: the deleted text is left out",
        "loss: 1 header or footer was left out",
        "loss: 1 piece of hidden text was left out",
    ];
    let notes = [
        "warning: 1 tracked insertion was applied: it is ordinary text now",
        "warning: 1 piece of highlighted text is kept without its highlight",
        "warning: 1 text box is written after the body text",
        "warning: 1 drawn shape without text was left out",
    ];
    // One picture is not in the file at all; the metafile and the
    // object's preview are.
    let named = "loss: 2 pictures were left out: the text gives only their names";
    let in_html = "loss: 1 picture was left out: the text gives only its name";
    let missing = "loss: 1 picture was left out";
    for (to, pictures) in [
        ("markdown", vec![missing, named]),
        ("html", vec![missing, in_html]),
        ("text", vec!["loss: 3 pictures were left out"]),
    ] {
        let expected: Vec<&str> = start
            .into_iter()
            .chain(pictures)
            .chain(WORD_LOSSES)
            .chain(notes)
            .chain(WORD_WARNINGS)
            .collect();
        assert_eq!(said("docx", to, &document), expected, "{to}");
    }
    let markdown = text("docx", "markdown", &document);
    for kept in [
        "Kept and added",
        "Blue",
        "Plan",
        "Boxed",
        "Really?",
        "E=mc2",
    ] {
        assert!(markdown.contains(kept), "{kept}: {markdown}");
    }
    for gone in ["gone", "moved", "hidden", "Red"] {
        assert!(!markdown.contains(gone), "{gone}: {markdown}");
    }
}

#[test]
fn word_into_document_formats() {
    let document = everything_in_word();
    let common: Vec<&str> = ["loss: 1 picture was left out"]
        .into_iter()
        .chain(WORD_LOSSES)
        .chain(WORD_WARNINGS)
        .collect();
    for to in ["odt", "rtf"] {
        assert_eq!(said("docx", to, &document), common, "{to}");
    }
    let hidden = "loss: 1 piece of hidden text was left out";
    let mut pages = common.clone();
    pages.insert(0, hidden);
    assert_eq!(said("docx", "pages", &document), pages);
    assert_eq!(
        said("docx", "epub", &document),
        [
            "loss: 2 tracked deletions were applied: the deleted text is left out",
            "loss: 1 comment was left out",
            "loss: 1 header or footer was left out",
            hidden,
            "loss: 2 pictures were left out",
            WORD_LOSSES[0],
            WORD_LOSSES[1],
            "warning: 1 tracked insertion was applied: it is ordinary text now",
            "warning: 1 drawn shape without text was left out",
            WORD_WARNINGS[0],
            WORD_WARNINGS[1],
        ]
    );
}

/// What a format has no place for by its nature is in the declared
/// fidelity, and is not said again.
#[test]
fn a_plain_word_document_says_nothing() {
    let document = word(
        r#"<w:p><w:pPr><w:jc w:val="center"/></w:pPr><w:r><w:rPr><w:rFonts w:ascii="Georgia"/><w:color w:val="FF0000"/><w:sz w:val="40"/><w:u w:val="single"/></w:rPr><w:t>Styled</w:t></w:r></w:p>
        <w:sectPr><w:footerReference w:type="default" r:id="rId2"/><w:pgSz w:w="8000" w:h="9000"/></w:sectPr>"#,
    );
    // The package's one comment is on no text.
    for to in ["markdown", "html", "text", "odt", "rtf", "pages", "pdf"] {
        assert_eq!(said("docx", to, &document), NONE, "{to}");
    }
}

#[test]
fn pictures_go_into_html() {
    let document = word(&picture("rId3"));
    assert_eq!(said("docx", "html", &document), NONE);
    let html = text("docx", "html", &document);
    assert!(
        html.contains("src=\"data:image/png;base64,cG5n\""),
        "{html}"
    );
}

const PAGE: &str = r#"<html><head><title>T</title><style>p{}</style></head><body>
<!-- menu --><nav>Menu</nav>
<svg aria-hidden="true"><path d="M0 0"/></svg><svg><path d="M0 0"/></svg>
<script>run()</script>
<iframe src="https://example.com"></iframe><video src="a.mp4">no video</video>
<form><p>Name <input name="n" value="Ada &amp; co"> <input type="search"> <input type="password" value="secret">
<select><option>Red<option selected>Blue</select> <textarea>Some
words</textarea><textarea></textarea> <input type="submit" value="Go"></p></form>
<p>So <math><mi>x</mi><mo>=</mo><mn>2</mn><annotation>x=2 tex</annotation></math> holds</p>
</body></html>"#;

#[test]
fn html_says_what_it_leaves_out() {
    for to in [
        "markdown", "text", "docx", "odt", "rtf", "pages", "epub", "pdf",
    ] {
        assert_eq!(
            said("html", to, PAGE.as_bytes()),
            [
                "loss: 1 drawing was left out",
                "loss: 2 videos, sounds or embedded pages were left out",
                "warning: 1 equation is written as plain text",
                "warning: 3 form fields are written as plain text",
                "warning: 1 HTML comment was left out",
            ],
            "{to}"
        );
    }
    let text = text("html", "text", PAGE.as_bytes());
    assert!(text.contains("Name Ada & co Blue Some words"), "{text}");
    assert!(text.contains("So x=2 holds"), "{text}");
    for gone in ["secret", "Red", "run()", "tex"] {
        assert!(!text.replace("text", "").contains(gone), "{gone}: {text}");
    }
    let plain = "<h1>A</h1><p>b <b>c</b> <a href=\"https://d.example\">d</a></p>";
    assert_eq!(said("html", "markdown", plain.as_bytes()), NONE);
}

#[test]
fn html_inside_markdown_is_read() {
    let markdown = "# A\n\n<div align=\"center\">\n<h2>Inside</h2>\n<table><tr><th>x</th></tr><tr><td>1</td></tr></table>\n</div>\n\nOne<br>two <kbd>K</kbd> <img src=\"a.png\" alt=\"Logo\">\n\n<details>\n\n*still* Markdown\n\n</details>\n\n<!-- note -->\n";
    let expected = [
        "warning: 1 HTML comment was left out",
        "warning: 1 raw HTML tag was left out, the text around it kept",
    ];
    for to in ["text", "docx", "odt", "rtf", "pages", "epub"] {
        assert_eq!(said("markdown", to, markdown.as_bytes()), expected, "{to}");
    }
    assert_eq!(
        said("markdown", "pdf", markdown.as_bytes()),
        [
            expected[0],
            expected[1],
            "loss: 1 picture was left out: its alt text stands in for it (not found, not readable, or in a table)",
        ]
    );
    let text = text("markdown", "text", markdown.as_bytes());
    for kept in ["Inside", "x", "1", "One\ntwo K Logo", "still Markdown"] {
        assert!(text.contains(kept), "{kept}: {text}");
    }
    // Into HTML it goes as it is.
    assert_eq!(said("markdown", "html", markdown.as_bytes()), NONE);
}

/// A workbook of one shown and one hidden sheet.
fn workbook(sheet: &str) -> Vec<u8> {
    package(&[
        (
            "xl/workbook.xml",
            r#"<workbook xmlns:r="r"><sheets><sheet name="Shown" r:id="rId1"/><sheet name="Notes" state="hidden" r:id="rId2"/></sheets></workbook>"#,
        ),
        (
            "xl/_rels/workbook.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Target="worksheets/sheet1.xml"/><Relationship Id="rId2" Target="worksheets/sheet2.xml"/></Relationships>"#,
        ),
        ("xl/worksheets/sheet1.xml", sheet),
        (
            "xl/worksheets/sheet2.xml",
            r#"<worksheet><sheetData><row r="1"><c r="A1"><v>7</v></c></row></sheetData></worksheet>"#,
        ),
        (
            "xl/worksheets/_rels/sheet1.xml.rels",
            r#"<Relationships><Relationship Id="rId1" Type="t/comments" Target="../comments1.xml"/><Relationship Id="rId2" Type="t/drawing" Target="/xl/drawings/drawing1.xml"/></Relationships>"#,
        ),
        (
            "xl/comments1.xml",
            r#"<comments><commentList><comment ref="A1"><text><t>why</t></text></comment><comment ref="B1"><text><t>how</t></text></comment></commentList></comments>"#,
        ),
        (
            "xl/drawings/drawing1.xml",
            r#"<xdr:wsDr xmlns:xdr="x" xmlns:a="a" xmlns:c="c" xmlns:mc="m"><xdr:graphicFrame><c:chart r:id="rId1"/></xdr:graphicFrame><xdr:pic/><xdr:sp><xdr:txBody><a:t>Said</a:t></xdr:txBody></xdr:sp><xdr:sp></xdr:sp><mc:AlternateContent><mc:Fallback><xdr:sp><a:t>no chart</a:t></xdr:sp></mc:Fallback></mc:AlternateContent></xdr:wsDr>"#,
        ),
    ])
}

#[test]
fn excel_says_what_cells_do_not_hold() {
    let sheet = r#"<worksheet><dimension ref="A1:C3"/><cols><col min="2" max="3" hidden="1"/><col min="4" max="16384" hidden="1"/></cols><sheetData>
        <row r="1"><c r="A1" t="inlineStr"><is><t>a</t></is></c><c r="B1" t="inlineStr"><is><t>b</t></is></c><c r="C1" t="inlineStr"><is><t>c</t></is></c></row>
        <row r="2" hidden="1"><c r="A2"><f>1+1</f><v>2</v></c><c r="B2"><f>NOW()</f></c><c r="C2"><v>3</v></c></row>
        </sheetData><conditionalFormatting><cfRule/><cfRule/></conditionalFormatting><dataValidations><dataValidation/></dataValidations></worksheet>"#;
    let expected = [
        "loss: 2 comments were left out",
        "loss: 1 picture was left out",
        "loss: 1 chart was left out",
        "loss: 1 drawing was left out",
        "loss: 1 formula was saved as its value",
        "loss: 1 formula has no value stored in the file: its cell is empty",
        "loss: 1 hidden sheet is written like the others, no longer hidden",
        "loss: 1 hidden row is written like the others, no longer hidden",
        "loss: 2 hidden columns are written like the others, no longer hidden",
        "warning: 1 drawn shape without text was left out",
        "warning: 2 conditional formats were left out: the cells keep their values",
        "warning: 1 data validation rule was left out: the cells keep their values",
    ];
    for to in ["csv", "tsv", "json", "markdown", "ods", "numbers"] {
        assert_eq!(said("xlsx", to, &workbook(sheet))[..12], expected, "{to}");
    }
}

#[test]
fn hidden_columns_are_counted_whatever_the_dimension_says() {
    let line = "loss: 1 hidden column is written like the others, no longer hidden";
    // Left out, as many programs do, or not wide enough.
    for dimension in [
        "",
        r#"<dimension ref="A1"/>"#,
        r#"<dimension ref="A1:B1"/>"#,
    ] {
        let sheet = format!(
            r#"<worksheet>{dimension}<cols><col min="2" max="2" hidden="true"/><col min="3" max="16384" hidden="1"/></cols><sheetData>
            <row r="1"><c r="A1"><v>1</v></c><c r="B1"><v>2</v></c></row></sheetData></worksheet>"#
        );
        let told = said("xlsx", "csv", &workbook(&sheet));
        assert!(
            told.iter().any(|said| said == line),
            "{dimension}: {told:?}"
        );
    }
}

#[test]
fn ods_says_what_cells_do_not_hold() {
    let content = r#"<office:document-content><office:automatic-styles><style:style style:name="ta1" style:family="table"><style:table-properties table:display="true"/></style:style><style:style style:name="ta2" style:family="table"><style:table-properties table:display="false"/></style:style></office:automatic-styles><office:body><office:spreadsheet>
        <table:content-validations><table:content-validation table:name="v"/></table:content-validations>
        <table:table table:name="A" table:style-name="ta1"><table:shapes><draw:frame><draw:object/><draw:image/></draw:frame><draw:frame><draw:image/></draw:frame></table:shapes><table:table-column table:visibility="collapse" table:number-columns-repeated="2"/><table:table-column table:visibility="collapse" table:number-columns-repeated="16382"/>
        <table:table-row table:visibility="filter"><table:table-cell table:formula="of:=1+1" office:value-type="float" office:value="2"><office:annotation><text:p>why</text:p></office:annotation><text:p>2</text:p></table:table-cell><table:table-cell table:formula="of:=NOW()"/></table:table-row>
        <calcext:conditional-formats><calcext:conditional-format/></calcext:conditional-formats></table:table>
        <table:table table:name="B" table:style-name="ta2"><table:table-row><table:table-cell office:value-type="float" office:value="7"><text:p>7</text:p></table:table-cell></table:table-row></table:table>
        </office:spreadsheet></office:body></office:document-content>"#;
    let book = package(&[("content.xml", content)]);
    let expected = [
        "loss: 1 comment was left out",
        "loss: 1 picture was left out",
        "loss: 1 chart was left out",
        "loss: 1 formula was saved as its value",
        "loss: 1 formula has no value stored in the file: its cell is empty",
        "loss: 1 hidden sheet is written like the others, no longer hidden",
        "loss: 1 hidden row is written like the others, no longer hidden",
        "loss: 2 hidden columns are written like the others, no longer hidden",
        "warning: 1 conditional format was left out: the cells keep their values",
        "warning: 1 data validation rule was left out: the cells keep their values",
    ];
    for to in ["csv", "tsv", "json", "markdown", "xlsx", "numbers"] {
        assert_eq!(said("ods", to, &book), expected, "{to}");
    }
}

#[test]
fn numbers_says_what_cells_do_not_hold() {
    let path = "tests/fixtures/numbers/formats.numbers";
    let bytes = std::fs::read(path).expect("fixture");
    for to in ["csv", "tsv", "xlsx", "ods"] {
        let said = said("numbers", to, &bytes);
        assert_eq!(
            said[..2],
            [
                "loss: 1 comment was left out",
                "loss: 192 formulas were saved as their values",
            ],
            "{to}"
        );
    }
}

#[test]
fn opendocument_text_into_other_formats() {
    let content = r#"<office:document-content><office:automatic-styles><style:style style:name="T1" style:family="text"><style:text-properties text:display="none"/></style:style></office:automatic-styles><office:body><office:text>
        <text:tracked-changes><text:changed-region text:id="c1"><text:deletion><text:p>gone</text:p></text:deletion></text:changed-region></text:tracked-changes>
        <text:p>Kept<text:change text:change-id="c1"/><text:span text:style-name="T1">hidden</text:span><office:annotation office:name="a"><text:p>why</text:p></office:annotation></text:p>
        <text:p><draw:frame svg:width="1cm" svg:height="1cm"><draw:object xlink:href="./Object 1"/></draw:frame><draw:control/><draw:line/><draw:frame><draw:plugin/></draw:frame></text:p>
        </office:text></office:body></office:document-content>"#;
    let document = package(&[("content.xml", content)]);
    let always = [
        "loss: 1 embedded object was left out, but for any picture of it",
        "loss: 1 form field was left out, with what was filled in",
        "loss: 1 video, sound or embedded page was left out",
    ];
    let shape = "warning: 1 drawn shape without text was left out";
    for to in ["markdown", "html", "text", "pdf"] {
        let said = said("odt", to, &document);
        assert_eq!(
            said[..2],
            [
                "loss: 1 tracked deletion was applied: the deleted text is left out",
                "loss: 1 piece of hidden text was left out",
            ],
            "{to}"
        );
        assert_eq!(said[2..5], always, "{to}");
        assert_eq!(said[5..], [shape], "{to}");
    }
    for to in ["docx", "rtf"] {
        let said = said("odt", to, &document);
        assert_eq!(said[..3], always, "{to}");
        assert_eq!(said[3..], [shape], "{to}");
    }
}

#[test]
fn rtf_into_other_formats() {
    let document = br"{\rtf1\ansi{\*\revtbl{Unknown;}{Ann;}}{\header Top\par}Kept {\deleted\revauthdel1 gone}{\revised\revauth1 new}{\v hidden}{\object\objemb{\*\objdata 00}{\result shown}}{\mmath x}{\field{\*\fldinst FORMTEXT{\*\formfield{\ffname a}}}{\fldrslt Ada}}\par}";
    let expected = [
        "loss: 1 tracked deletion was applied: the deleted text is left out",
        "loss: 1 header or footer was left out",
        "loss: 1 piece of hidden text was left out",
        "loss: 1 embedded object was left out, but for any picture of it",
        "loss: 1 equation was left out",
        "warning: 1 tracked insertion was applied: it is ordinary text now",
        "warning: 1 form field is written as plain text",
    ];
    for to in ["markdown", "html", "text", "pdf", "epub"] {
        assert_eq!(said("rtf", to, document), expected, "{to}");
    }
    for to in ["docx", "odt"] {
        assert_eq!(
            said("rtf", to, document),
            [expected[3], expected[4], expected[6]],
            "{to}"
        );
    }
}

#[test]
fn pages_into_other_formats() {
    let read =
        |name: &str| std::fs::read(format!("tests/fixtures/pages/{name}.pages")).expect("fixture");
    for to in ["markdown", "html", "text", "pdf", "epub"] {
        assert_eq!(
            said("pages", to, &read("notes"))[0],
            "loss: 1 tracked deletion was applied: the deleted text is left out",
            "{to}"
        );
        assert_eq!(
            said("pages", to, &read("headers"))[0],
            "loss: 4 headers and footers were left out",
            "{to}"
        );
    }
    for name in ["notes", "headers"] {
        for to in ["docx", "odt", "rtf"] {
            assert_eq!(said("pages", to, &read(name)), NONE, "{name} -> {to}");
        }
    }
    let equations = "warning: 4 equations are written as plain text";
    assert_eq!(said("pages", "docx", &read("equations")), [equations]);
    assert_eq!(said("pages", "epub", &read("equations")), NONE);
}

/// A PDF of `objects`, numbered from 1, the first its catalog.
fn pdf(objects: &[&str]) -> Vec<u8> {
    let mut out = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let table = out.len();
    out.push_str(&format!("xref\n0 {}\n", objects.len() + 1));
    out.push_str("0000000000 65535 f \n");
    for offset in offsets {
        out.push_str(&format!("{offset:010} 00000 n \n"));
    }
    out.push_str(&format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{table}\n%%EOF\n",
        objects.len() + 1
    ));
    out.into_bytes()
}

#[test]
fn pdf_into_document_formats() {
    let content = "BT /F1 12 Tf 72 700 Td (Words) Tj ET q /Im1 Do Q";
    let stream = format!(
        "<< /Length {} >>\nstream\n{content}\nendstream",
        content.len()
    );
    let document = pdf(&[
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> /XObject << /Im1 6 0 R >> >> /Annots [7 0 R 8 0 R 9 0 R 10 0 R] >>",
        &stream,
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        "<< /Type /XObject /Subtype /Image /Width 1 /Height 1 /BitsPerComponent 8 /ColorSpace /DeviceGray /Length 1 >>\nstream\n0\nendstream",
        "<< /Type /Annot /Subtype /Text /Contents (Check this) >>",
        "<< /Type /Annot /Subtype /Widget /FT /Tx /V (Ada) >>",
        "<< /Type /Annot /Subtype /Widget /FT /Btn /V /Off >>",
        "<< /Type /Annot /Subtype /Link /Contents (a link) >>",
    ]);
    for to in ["markdown", "html", "text", "docx", "odt", "epub"] {
        assert_eq!(
            said("pdf", to, &document),
            [
                "loss: 1 comment was left out",
                "loss: 1 picture was left out",
                "loss: 1 form field was left out, with what was filled in",
            ],
            "{to}"
        );
    }
}

#[test]
fn a_book_says_what_its_chapters_left_out() {
    let book = package(&[
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="book.opf"/></rootfiles></container>"#,
        ),
        (
            "book.opf",
            r#"<package><manifest><item id="a" href="a.xhtml" media-type="application/xhtml+xml"/><item id="b" href="b.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/><itemref idref="b"/></spine></package>"#,
        ),
        (
            "a.xhtml",
            "<html><body><p>One</p><audio src=\"a.mp3\"></audio></body></html>",
        ),
        (
            "b.xhtml",
            "<html><body><p>Two</p><video src=\"b.mp4\"></video></body></html>",
        ),
    ]);
    for to in ["markdown", "html", "text", "docx", "odt", "rtf", "pages"] {
        assert_eq!(
            said("epub", to, &book),
            ["loss: 2 videos, sounds or embedded pages were left out"],
            "{to}"
        );
    }
}

#[test]
fn comments_and_repeated_keys_of_data_files() {
    let yaml = b"# top\na: 1 # one\nb: [1, # in\n 2]\nc: \"# no\"\nd: |\n  # text\n";
    assert_eq!(
        said("yaml", "json", yaml),
        ["loss: 3 comments were left out"]
    );
    assert_eq!(said("yaml", "json", b"a: 1\nb: x#y\n"), NONE);
    assert_eq!(
        said("yaml", "json", b"a: 1\n---\nb: 2\n"),
        ["warning: 2 documents in one file are written as one array"]
    );
    let toml = b"# top\na = 1 # one\nb = \"# no\"\nc = [ # in\n 1 ]\n";
    for to in ["json", "yaml"] {
        assert_eq!(said("toml", to, toml), ["loss: 3 comments were left out"]);
    }
    let json = br#"{"a":1,"b":{"x":1,"x":[2]},"a":3}"#;
    let repeated = "loss: 2 repeated keys were dropped: the last value given is kept";
    assert_eq!(said("json", "toml", json), [repeated]);
    assert_eq!(text("json", "toml", json), "a = 3\n\n[b]\nx = [2]\n");
    assert_eq!(text("json", "yaml", json), "a: 3\nb:\n  x:\n    - 2\n");
}

/// The pictures an HTML page points to, percent-decoded.
fn sources(html: &[u8]) -> Vec<String> {
    let html = std::str::from_utf8(html).expect("text");
    let sources = html.split("<img src=\"").skip(1);
    sources
        .map(|rest| sublime::io::scan::percent_decoded(rest.split('"').next().unwrap()).to_string())
        .collect()
}

/// Every path given with `--images names` is a file of the source; the
/// picture is said to be left out exactly when it is not in the page.
#[test]
fn pictures_go_into_html_as_asked() {
    let chapter = r#"<html><body><p><img src="../img/a%20b%25%231.png"/><img src="../more/a%20b%25%231.png"/></p></body></html>"#;
    let book = package(&[
        ("mimetype", "application/epub+zip"),
        (
            "META-INF/container.xml",
            r#"<container><rootfiles><rootfile full-path="OPS/book.opf"/></rootfiles></container>"#,
        ),
        (
            "OPS/book.opf",
            r#"<package><manifest><item id="a" href="text/a.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="a"/></spine></package>"#,
        ),
        ("OPS/text/a.xhtml", chapter),
        ("OPS/img/a b%#1.png", "one"),
        ("OPS/more/a b%#1.png", "two"),
    ]);
    let read = |path: &str| std::fs::read(format!("tests/fixtures/{path}")).expect("fixture");
    let with = |images| ConvertOptions {
        images,
        ..ConvertOptions::default()
    };
    // From a book by file name when nothing is asked, as 1.8.0 wrote it.
    let fixture = read("epub/pandoc-images.epub");
    let (html, said) = convert("epub", "html", &fixture);
    assert_eq!(sources(&html), ["file0.png", "file1.png", "file0.png"]);
    assert_eq!(
        said,
        ["loss: 3 pictures were left out: the text gives only their names"]
    );
    let (html, _) = convert_with("epub", "html", &book, &with(Some(Images::Names)));
    assert_eq!(
        sources(&html),
        ["OPS/img/a b%#1.png", "OPS/more/a b%#1.png"]
    );
    for (from, file, embeds) in [
        ("epub", fixture, false),
        ("docx", word(&picture("rId3")), true),
        ("odt", read("odt/lo-images.odt"), true),
        ("pages", read("pages/images.pages"), true),
    ] {
        for images in [None, Some(Images::Embed), Some(Images::Names)] {
            let (html, said) = convert_with(from, "html", &file, &with(images));
            let sources = sources(&html);
            assert!(!sources.is_empty(), "{from}");
            let is_embedded = match images {
                None => embeds,
                Some(images) => images == Images::Embed,
            };
            for source in &sources {
                assert_eq!(source.starts_with("data:"), is_embedded, "{from}: {source}");
                if images == Some(Images::Names) {
                    let archive = sublime::io::zip::ZipArchive::parse(&file).expect("parses");
                    assert!(archive.find(source).is_some(), "{from}: {source}");
                }
            }
            let is_said = said.iter().any(|line| line.contains("the text gives only"));
            assert_eq!(is_said, !is_embedded, "{from} {images:?}: {said:?}");
        }
    }
}

/// A few bytes can show one picture again and again: past a limit it is
/// named, and said.
#[test]
fn a_picture_shown_again_and_again_is_not_written_without_end() {
    let shown = picture("rId3").repeat(70);
    let small = word(&shown);
    assert_eq!(said("docx", "html", &small), NONE);
    let mut zip = ZipWriter::new(Vec::new());
    let archive = sublime::io::zip::ZipArchive::parse(&small).expect("parses");
    for name in ["word/document.xml", "word/_rels/document.xml.rels"] {
        let mut part = Vec::new();
        archive
            .read(archive.find(name).expect("a part"), &mut part)
            .expect("reads");
        zip.add(name, &part).expect("adds");
    }
    zip.add("word/media/image1.png", &vec![7u8; 1 << 20])
        .expect("adds");
    let large = zip.finish().expect("finishes");
    assert_eq!(
        said("docx", "html", &large),
        ["loss: 5 pictures were left out: the text gives only their names"]
    );
}
