use super::*;

fn plain() -> Style {
    Style::new()
}

fn drawn(text: &str, width: usize) -> Vec<String> {
    let line =
        |r: &Row| r.spans.iter().map(|s| s.content.as_ref()).collect::<String>().trim_end().to_string();
    rows(text, width, plain()).iter().map(line).collect()
}

/// The original text of each row that has any.
fn sources(text: &str, width: usize) -> Vec<&str> {
    let all = rows(text, width, plain()).into_iter().map(|r| &text[r.source]);
    all.filter(|s| !s.is_empty()).collect()
}

const MIXED: &str = "\
## Cause

Each *line* is **rounded, and then the sum is rounded** again in `refund()`.
See [the docs](https://example.com/a), &amp; https://example.com/b.

1. Round once
   - at the end
   - [x] not before
2. Add a test:

   ```rust
   fn main() {

       round(total);
   }
   ```

> Mind the yen.
> It has no cents.

| Case | Before | After |
|:--|--:|:-:|
| Split in **three** | 9.99 | 10 |
| One | 10 | 10 |

---
Done ~5 of ~~6~~ 7.

[1]: https://example.com/c
";

#[test]
fn draws_each_kind_of_block() {
    let want = "\
Cause

Each line is rounded, and then the sum is
rounded again in refund().
See the docs (https://example.com/a), &
https://example.com/b.

1. Round once
   • at the end
   ✓ not before
2. Add a test:

    fn main() {

        round(total);
    }

│ Mind the yen.
│ It has no cents.

Case           │ Before │ After
───────────────┼────────┼──────
Split in three │   9.99 │  10
One            │     10 │  10

────────────────────────────────────────────
Done ~5 of 6 7.

[1]: https://example.com/c";
    assert_eq!(drawn(MIXED, 44).join("\n"), want);
}

#[test]
fn styles_words() {
    let all = rows("a **b** *c* `d` ***e***", 40, plain()).remove(0).spans;
    let style = |text: &str| all.iter().find(|s| s.content == text).unwrap().style;
    assert_eq!(style("b"), bold(plain()));
    assert_eq!(style("c"), plain().add_modifier(Modifier::ITALIC));
    assert_eq!(style("d").fg, Some(theme().working));
    assert_eq!(style("e"), bold(plain()).add_modifier(Modifier::ITALIC));
}

#[test]
fn rows_point_at_the_original_text() {
    assert_eq!(
        sources("Each **line** is\n- `rounded` twice\n\n```sh\ncargo test\n```\n\n|a|b|\n|-|-|\n|1|2|", 40),
        ["Each **line** is", "- `rounded` twice", "cargo test", "|a|b|", "|1|2|"]
    );
    // A wrapped line is one piece of the original.
    assert_eq!(sources("one **two three** four", 10), ["one **two", "three** four"]);
    assert_eq!(sources("see [a](http://b.c) now", 60), ["see [a](http://b.c) now"]);
}

/// Copying slices the text with these, so they must be in order and never split a character.
#[test]
fn sources_are_in_order_at_every_width() {
    let odd = "- \n- é**ñ**\n\n```\n\n\tx\n```\n> - a\n>\n>   b\n\n<b>hi</b>\n\n&#27;[31m &copy;\n\n|a|\n|-|\n\n![](x.png)\n\n[![i](a)](b)\n\n    indented\n\n* * *\n```\nopen";
    for text in [MIXED, odd, "", "~a~", "**", "|", "日本語の**長い**文章です"] {
        for width in 0..70 {
            let mut last = 0..0;
            for row in rows(text, width, plain()) {
                assert!(
                    row.source.start >= last.start && row.source.end >= last.end,
                    "{width} {row:?} {last:?}"
                );
                assert!(text.get(row.source.clone()).is_some(), "{width} {row:?}");
                assert!(row.spans.iter().all(|s| !s.content.contains(char::is_control)), "{row:?}");
                last = row.source;
            }
        }
    }
}

#[test]
fn text_that_only_looks_like_markdown_stays() {
    for text in [
        "Use Vec<String> here",
        "src/**/*.rs",
        "snake_case_name",
        "0 * * * *",
        "~5 or ~10",
        "a ~b~ c",
        "[2][1]",
        "1 < 2",
    ] {
        assert_eq!(drawn(text, 60), [text]);
    }
}

#[test]
fn a_wide_table_wraps_its_cells_and_then_becomes_a_list() {
    let text = "| File | Change |\n|-|-|\n| src/refund.rs | Rounds once at the end |\n| b | c |";
    assert_eq!(
        drawn(text, 28),
        [
            "File          │ Change",
            "──────────────┼─────────────",
            "src/refund.rs │ Rounds once",
            "              │ at the end",
            "b             │ c"
        ]
    );
    assert_eq!(
        drawn(text, 16),
        ["File: src/", "refund.rs", "Change: Rounds", "once at the end", "", "File: b", "Change: c"]
    );
}
