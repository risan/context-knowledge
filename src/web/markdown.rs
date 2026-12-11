use maud::{Markup, PreEscaped};
use pulldown_cmark::{CodeBlockKind, Event, Parser, Tag, TagEnd, html};

/// Renders a record body as basic Markdown. Raw HTML becomes text, links lose
/// their markup, images become their alt text, and a code fence loses its
/// language, so the output never holds a tag, attribute or URL that the body
/// itself wrote.
pub fn render(body: &str) -> Markup {
    let mut events = Vec::new();
    let mut link: Option<LinkText> = None;

    for event in Parser::new(body) {
        match event {
            Event::Html(text) | Event::InlineHtml(text) => events.push(Event::Text(text)),
            Event::SoftBreak => events.push(Event::HardBreak),
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = Some(LinkText {
                    destination: dest_url.to_string(),
                    text: String::new(),
                });
            }
            Event::End(TagEnd::Link) => {
                if let Some(finished) = link.take()
                    && finished.destination != finished.text
                {
                    events.push(Event::Text(format!(" ({})", finished.destination).into()));
                }
            }
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => {}
            // The info string would become a `class` attribute; drop it.
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => {
                events.push(Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)));
            }
            other => {
                if let Some(open) = link.as_mut()
                    && let Event::Text(text) | Event::Code(text) = &other
                {
                    open.text.push_str(text);
                }
                events.push(other);
            }
        }
    }

    let mut out = String::new();
    html::push_html(&mut out, events.into_iter());

    PreEscaped(out)
}

struct LinkText {
    destination: String,
    text: String,
}

#[cfg(test)]
mod tests {
    use regex::Regex;

    use super::*;

    fn html(body: &str) -> String {
        render(body).into_string()
    }

    #[test]
    fn renders_inline_code_fences_bold_lists_and_breaks() {
        let out = html(
            "a `x` **b** *c*\n\n```\nlet y = 1;\n```\n\n- item\n- two\n\n1. first\n2. second\n\nline1\nline2",
        );

        assert!(out.contains("<code>x</code>"), "{out}");
        assert!(out.contains("<pre><code>"), "{out}");
        assert!(out.contains("<strong>b</strong>"), "{out}");
        assert!(out.contains("<em>c</em>"), "{out}");
        assert!(out.contains("<ul>"), "{out}");
        assert!(out.contains("<ol>"), "{out}");
        assert!(out.contains("line1<br />"), "{out}");
    }

    #[test]
    fn raw_html_is_text() {
        let out = html("<script>alert(1)</script>\n\ntext <b onclick=x> more");

        assert!(out.contains("&lt;script&gt;"), "{out}");
        assert!(out.contains("&lt;b onclick=x&gt;"), "{out}");
        assert!(!out.contains("<script"), "{out}");
        assert!(!out.contains("<b "), "{out}");
    }

    #[test]
    fn links_and_images_lose_their_markup() {
        let out = html(
            "[t](javascript:alert(1)) and <http://x.y> and ![alt](http://x/y.png) and [same](same)",
        );

        assert!(!out.contains("<a"), "{out}");
        assert!(!out.contains("href="), "{out}");
        assert!(!out.contains("<img"), "{out}");
        assert!(!out.contains("src="), "{out}");
        assert!(!out.contains("href=\"http"), "{out}");
        assert!(out.contains("t (javascript:alert(1))"), "{out}");
        assert!(out.contains("alt"), "{out}");
        assert!(out.contains("http://x.y"), "{out}");
    }

    #[test]
    fn fence_info_string_never_reaches_an_attribute() {
        let out =
            html("```\"><script>alert(1)</script> rust\ncode\n```\n\n```rust\nlet x = 1;\n```");

        assert!(!out.contains("class="), "{out}");
        assert!(!out.contains("<script"), "{out}");
        assert!(out.contains("<pre><code>code"), "{out}");
        assert!(out.contains("let x = 1;"), "{out}");
    }

    #[test]
    fn the_only_body_derived_attribute_is_a_numeric_list_start() {
        let out = html("2. two\n3. three\n\n```a\nb\n```\n\n# head\n\n> quote\n\n---");

        assert!(out.contains("<ol start=\"2\">"), "{out}");
        let without_start = out.replace("<ol start=\"2\">", "<ol>");
        assert!(
            !Regex::new(r"<[a-z0-9]+ [^>]*=")
                .unwrap()
                .is_match(&without_start),
            "{out}"
        );
    }

    #[test]
    fn tables_are_not_enabled() {
        let out = html("| a | b |\n|---|:-:|\n| 1 | 2 |");

        assert!(!out.contains("<table"), "{out}");
        assert!(!out.contains("style="), "{out}");
    }
}
