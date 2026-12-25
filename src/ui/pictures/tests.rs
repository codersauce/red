use super::*;
use crate::{
    agent_images::absolute,
    mermaid::{Budget, MermaidDrawing},
    ui::markdown::render_conversation_markdown_lines,
};

fn known(files: &[(&str, u32, u32)]) -> Pictures {
    let mut pictures = Pictures {
        base: absolute("/work"),
        ..Pictures::default()
    };
    for (file, width, height) in files {
        let size = PixelSize {
            width: *width,
            height: *height,
        };
        pictures
            .sizes
            .insert(ImageSource::File(absolute(file)), size);
    }
    pictures
}

fn text(line: &RenderedTextLine) -> String {
    line.spans.iter().map(|span| span.text.as_str()).collect()
}

fn render(markdown: &str, pictures: &Pictures) -> Vec<RenderedTextLine> {
    render_conversation_markdown_lines(
        markdown,
        40,
        MermaidDrawing::Off,
        pictures,
        &Budget::default(),
    )
}

#[test]
fn a_picture_gets_rows_below_its_description() {
    let pictures = known(&[("/work/shot.png", 200, 100)]);
    let lines = render("Here:\n\n![The shot](shot.png)\n\nDone.", &pictures);
    let rows: Vec<_> = lines
        .iter()
        .map(|line| (text(line), line.pictures.len()))
        .collect();
    let row = |text: &str, pictures| (text.to_string(), pictures);
    assert_eq!(rows[..3], [row("Here:", 0), row("", 0), row("The shot", 0)]);
    // 200 x 100 pixels are 20 x 5 cells.
    assert_eq!(rows[3..8], vec![row("", 1); 5]);
    assert_eq!(rows[8..], [row("", 0), row("Done.", 0)]);
    let last = &lines[7].pictures[0];
    assert_eq!((last.cols, last.rows, last.index), (20, 5, 4));
    assert!(lines[3..8]
        .iter()
        .all(|line| line.selection == TextPanelLineSelection::Chrome));
}

#[test]
fn a_picture_that_cannot_be_shown_keeps_its_words() {
    let pictures = known(&[]);
    for (markdown, shown) in [
        ("![The shot](shot.png)", "The shot"),
        ("![](images/shot.png)", "shot.png"),
        ("![Badge](https://example.com/a.png)", "Badge"),
    ] {
        let lines = render(markdown, &pictures);
        assert_eq!(lines.len(), 1, "{markdown}");
        assert_eq!(text(&lines[0]), shown);
    }
}

#[test]
fn a_picture_in_a_list_or_quote_is_indented_with_it() {
    let pictures = known(&[("/work/a.png", 100, 40)]);
    let lines = render("- see ![a](a.png)", &pictures);
    assert_eq!(lines[1].pictures[0].column, 2);
    let lines = render("> ![a](a.png)", &pictures);
    assert_eq!(text(&lines[1]), "│ ");
    assert_eq!(lines[1].pictures[0].column, 2);
}

#[test]
fn a_table_shows_only_the_words() {
    let pictures = known(&[("/work/a.png", 100, 40)]);
    let lines = render("| a |\n|-|\n| ![pic](a.png) |", &pictures);
    assert!(lines.iter().all(|line| line.pictures.is_empty()));
    assert!(lines.iter().any(|line| text(line).contains("pic")));
}

#[test]
fn pictures_share_a_row_while_they_fit() {
    let files = [("/a", 100, 40), ("/b", 100, 80), ("/c", 200, 20)];
    let pictures = known(&files);
    let sources: Vec<_> = files
        .iter()
        .map(|(file, ..)| ImageSource::File(absolute(file)))
        .collect();
    let lines = pictures.rows(&sources, &[], 24, (24, 8));
    // 10x2 and 10x4 next to each other, then 20x1.
    let columns: Vec<Vec<_>> = lines
        .iter()
        .map(|line| line.pictures.iter().map(|it| it.column).collect())
        .collect();
    assert_eq!(
        columns,
        [vec![0, 11], vec![0, 11], vec![11], vec![11], vec![0]]
    );
}

#[test]
fn a_small_picture_is_not_enlarged_and_a_large_one_is_limited() {
    let pictures = known(&[("/icon", 32, 32), ("/tall", 1000, 4000)]);
    let rows = |file: &str| {
        let lines = pictures.rows(&[ImageSource::File(absolute(file))], &[], 60, IN_REPLY);
        (lines[0].pictures[0].cols, lines.len())
    };
    assert_eq!(rows("/icon"), (4, 2));
    assert_eq!(rows("/tall"), (8, 16));
}

#[test]
fn only_local_files_are_named() {
    let drive = if cfg!(windows) { "/C:" } else { "" };
    let names = format!(
        "![a](a%20b.png) ![b](<{}>) ![c](file://{drive}/e.png) ![n](//server/n.png) \
        ![d](https://x.y/z.png) ![e](data:image/png;base64,AAAA) `![f](f.png)`",
        absolute("/c d.png").display()
    );
    let files = ["/work/a b.png", "/c d.png", "/e.png"];
    assert_eq!(
        markdown_files(&names, &absolute("/work")),
        files.map(|file| ImageSource::File(absolute(file)))
    );
}

#[test]
fn a_reply_names_no_file_on_another_computer() {
    for destination in [
        r"//host.example/share/a.png",
        r"/\host.example/share/a.png",
        r"</%5Chost.example/share/a.png>",
        r"%5C/host.example/share/a.png",
        r"<%5C%5Chost.example%5Cshare%5Ca.png>",
        r"<%5C%5C?%5CUNC%5Chost.example%5Cshare%5Ca.png>",
        r"<%5C%5C.%5CC:%5Ca.png>",
        r"<file:////host.example/share/a.png>",
        r"<file:///%5Chost.example/share/a.png>",
        r"<file://host.example/share/a.png>",
        r"<~/%5C%5Chost.example%5Cshare%5Ca.png>",
    ] {
        let reply = format!("![x]({destination})");
        let files = markdown_files(&reply, &absolute("/work"));
        // Elsewhere, a backslash is an ordinary letter within a name.
        if cfg!(windows) || !destination.starts_with("<~") {
            assert_eq!(files, [], "{destination}");
        }
    }
}

#[cfg(windows)]
#[test]
fn a_workspace_on_another_computer_shows_its_own_pictures() {
    let base = Path::new(r"\\host.example\share\work");
    let files = markdown_files(
        "![a](a.png) ![b](/b.png) ![c](//host.example/share/c.png) ![d](//host.example/other/d.png)",
        base,
    );
    let own = [
        base.join("a.png"),
        r"\\host.example\share\b.png".into(),
        r"\\host.example\share\c.png".into(),
    ];
    assert_eq!(files, own.map(ImageSource::File));
}

#[cfg(windows)]
#[test]
fn a_drive_can_be_written_as_windows_does() {
    for base in [r"C:\work", r"\\?\C:\work"] {
        for picture in [
            "a.png",
            "C:/work/a.png",
            "<//?/C:/work/a.png>",
            r"<%5C%5C?%5CC:%5Cwork%5Ca.png>",
        ] {
            let files = markdown_files(&format!("![a]({picture})"), Path::new(base));
            let own = ImageSource::File(r"C:\work\a.png".into());
            assert_eq!(files, [own], "{picture} from {base}");
        }
    }
}
