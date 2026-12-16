//! Reading mode's pure half (`emblem_domain::reader`): `extract` takes the article out of a page's
//! HTML ("most prose, fewest links") and `render` writes it back as escaped HTML from a fixed
//! template. The fixtures are in `tests/reader/`: a clean article, one with a heavy page around it,
//! a link farm, a hostile page, a malformed one; the deep-nesting pages are generated here.
//!
//! Every test that parses a deep page runs on a thread with a small stack: a stack overflow
//! aborts the process (it is no panic), so a walk that recursed would end the run here, not pass.

// The helpers below unwrap: the workspace's `unwrap_used` is denied outside test code, and a
// `#[cfg(test)]` module is what makes the whole file test code (clippy.toml).
#[cfg(test)]
mod reader_tests {
    use emblem_domain::reader::{
        self, ARTICLE_MIN_CHARS, ARTICLE_MIN_PARAGRAPHS, Article, Block, Budget, MAX_BLOCK_CHARS,
        MAX_BLOCKS, MAX_DEPTH, MAX_HTML_CHARS, MAX_RENDERED_BYTES, ReaderTheme, Unlimited,
    };
    use emblem_primitives::SiteUrl;
    use std::time::{Duration, Instant};

    /// The bound a hostile shape must be read within on a quiet machine (the unoptimised test
    /// build): the slowest shape takes about 1.7 s there. It catches a square, not a slow machine.
    const HOSTILE_BOUND: Duration = Duration::from_secs(4);
    /// What `machine_speed` takes on a quiet machine (the author's Mac, the same test build; the
    /// task and the number are `rank_perf`'s, #64).
    const QUIET_SPEED: Duration = Duration::from_millis(66);
    /// The most the bound is scaled up: more than that is a regression, not a busy machine.
    const MAX_SLOWDOWN: f64 = 4.0;

    /// How fast this machine is now: the best of five runs of a fixed CPU task (sorting 300_000
    /// pseudo-random numbers), so a machine busy for the whole of it shows as slow and one busy
    /// for a moment does not. A loaded Mac or a GitHub runner took the shapes past 4 s with
    /// nothing wrong in the code (4.44 s, the CI of #100); the bound follows the machine instead.
    fn machine_speed() -> Duration {
        (0..5)
            .map(|_| {
                let start = Instant::now();
                let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
                let mut numbers: Vec<u64> = (0..300_000)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        x
                    })
                    .collect();
                numbers.sort_unstable();
                let sum = numbers
                    .iter()
                    .step_by(997)
                    .fold(0_u64, |a, b| a.wrapping_add(*b));
                std::hint::black_box(sum);
                start.elapsed()
            })
            .min()
            .unwrap_or_default()
    }

    /// `HOSTILE_BOUND`, scaled by how much slower than `QUIET_SPEED` the machine is now (never
    /// below 1, never above `MAX_SLOWDOWN`).
    fn hostile_bound_now() -> Duration {
        let slowdown = machine_speed().as_secs_f64() / QUIET_SPEED.as_secs_f64();
        HOSTILE_BOUND.mul_f64(slowdown.clamp(1.0, MAX_SLOWDOWN))
    }

    const CLEAN: &str = include_str!("reader/clean.html");
    const NOISY: &str = include_str!("reader/noisy.html");
    const LINKFARM: &str = include_str!("reader/linkfarm.html");
    const HOSTILE: &str = include_str!("reader/hostile.html");
    const MALFORMED: &str = include_str!("reader/malformed.html");

    fn base() -> SiteUrl {
        SiteUrl::parse("https://harbor.example/2026/lighthouse").unwrap()
    }

    fn extract(html: &str) -> Option<Article> {
        reader::extract(html, &base(), &Unlimited)
    }

    /// A budget on the real clock, as the engine's is: spent `limit` after it was made.
    struct Within {
        start: Instant,
        limit: Duration,
    }

    impl Within {
        fn new(limit: Duration) -> Within {
            Within {
                start: Instant::now(),
                limit,
            }
        }
    }

    impl Budget for Within {
        fn spent(&self) -> bool {
            self.start.elapsed() >= self.limit
        }
    }

    /// Runs `f` on a thread whose stack is 256 KiB: far too small for a walk that recurses once per
    /// level of a deep page.
    fn on_small_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
        std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap()
    }

    fn paragraph(text: &str) -> Block {
        Block::Paragraph(text.to_owned())
    }

    /// The text of every block that has text, in order.
    fn texts(article: &Article) -> Vec<&str> {
        article
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Heading { text, .. }
                | Block::Paragraph(text)
                | Block::Quote(text)
                | Block::ListItem { text, .. }
                | Block::Preformatted(text) => Some(text.as_str()),
                Block::Image { .. } => None,
            })
            .collect()
    }

    fn all_text(article: &Article) -> String {
        let mut out = article.title.clone();
        out.push('\n');
        out.push_str(article.byline.as_deref().unwrap_or(""));
        for t in texts(article) {
            out.push('\n');
            out.push_str(t);
        }
        out
    }

    // ---- extraction -------------------------------------------------------------------------------

    #[test]
    fn extracts_article_from_fixture() {
        let article = extract(CLEAN).expect("the clean fixture is an article");
        // The title is the article's own `h1`, not the social-card title or the `<title>` with its
        // site name.
        assert_eq!(article.title, "The Quiet Lighthouse");
        assert_eq!(article.byline.as_deref(), Some("Jane Doe"));
        let want = vec![
            paragraph(
                "For ninety years the lighthouse at Cape Merrow warned ships away from the rocks, and for the last thirty it did so without a keeper. Its lamp is turned on and off by a clock, and its fog signal is a recording.",
            ),
            Block::Heading {
                level: 2,
                text: "The last keeper".to_owned(),
            },
            paragraph(
                "Tomas Aldrey retired in 1994, the year the coast guard automated the light. He still walks up the hill every evening, he says, to check that the lamp is behaving, and to see whether the sea has changed its mind about anything.",
            ),
            Block::Image {
                src: SiteUrl::parse("https://harbor.example/img/lighthouse.jpg").unwrap(),
                alt: "The lighthouse at dusk".to_owned(),
            },
            Block::Quote("A light that nobody tends is still a promise somebody made.".to_owned()),
            paragraph(
                "The village has argued about the light for years. Some residents want it dark, because the beam sweeps their bedrooms. Others want it restored to a manned station, with a museum and a small cafe in the old keeper's cottage.",
            ),
            Block::ListItem {
                ordered: false,
                text: "The lamp burns from dusk until dawn.".to_owned(),
            },
            Block::ListItem {
                ordered: false,
                text: "The fog signal sounds every thirty seconds.".to_owned(),
            },
            Block::Preformatted("lamp: on 18:42\n  signal: off".to_owned()),
            paragraph(
                "On the night of the storm the clock failed, and the lamp stayed dark for eleven minutes. A fishing boat, the Marta, came in on the old marks, which Tomas had taught its skipper as a boy.",
            ),
        ];
        assert_eq!(article.blocks, want);
        // Nothing of the page around it.
        let text = all_text(&article);
        for gone in [
            "News",
            "Weather",
            "About us",
            "Privacy",
            "analytics",
            "hero.png",
        ] {
            assert!(!text.contains(gone), "{gone} leaked: {text}");
        }
    }

    #[test]
    fn a_heavy_page_gives_only_its_article() {
        let article = extract(NOISY).expect("the noisy fixture has an article");
        assert_eq!(article.title, "Rail Freight Is Back");
        assert_eq!(article.byline.as_deref(), Some("Marcus Webb"));
        let paragraphs: Vec<&str> = texts(&article);
        assert_eq!(paragraphs.len(), 4, "{paragraphs:?}");
        assert!(paragraphs[0].starts_with("After four decades of decline"));
        assert!(paragraphs[3].starts_with("The industry still faces"));
        let text = all_text(&article);
        for gone in [
            "Trending",
            "Sponsored",
            "Comments (48)",
            "First!",
            "Typical journalism",
            "Related stories",
            "Subscribe",
            "Terms",
            "Transport Editor",
        ] {
            assert!(!text.contains(gone), "{gone} leaked: {text}");
        }
    }

    #[test]
    fn no_article_gives_unavailable() {
        // A page of links is not an article: `None` is "reading mode is not available here".
        assert_eq!(extract(LINKFARM), None);
        assert_eq!(extract(""), None);
        assert_eq!(extract("   \n"), None);
        assert_eq!(extract("<html><body></body></html>"), None);
        assert_eq!(extract("just some plain text, no markup at all"), None);
        // Prose that is nearly all link is a menu, not an article.
        let menu = format!(
        "<body>{}</body>",
        (0..6)
            .map(|n| format!(
                "<p><a href=\"/{n}\">A long link text number {n} that is almost the whole paragraph, plus a word</a> and</p>"
            ))
            .collect::<String>()
    );
        assert_eq!(extract(&menu), None);
    }

    /// A page whose body is `lengths.len()` paragraphs of exactly those many characters.
    fn paragraphs_of(lengths: &[usize]) -> String {
        let body: String = lengths
            .iter()
            .map(|n| {
                let words =
                    "lorem ipsum dolor sit amet consectetur adipiscing elit ".repeat(n / 10 + 1);
                let text: String = words.chars().take(*n).collect();
                // The last character must not be a blank: whitespace is trimmed.
                let text = format!(
                    "{}x",
                    text.trim_end().chars().take(n - 1).collect::<String>()
                );
                format!("<p>{text}</p>")
            })
            .collect();
        format!("<html><body><article>{body}</article></body></html>")
    }

    #[test]
    fn the_article_threshold_is_a_named_number_with_a_test_either_side() {
        assert_eq!(ARTICLE_MIN_CHARS, 200);
        assert_eq!(ARTICLE_MIN_PARAGRAPHS, 3);
        // Exactly at the characters, three paragraphs: an article.
        let at = extract(&paragraphs_of(&[67, 67, 66])).expect("200 characters in 3 paragraphs");
        assert_eq!(at.blocks.len(), 3);
        assert_eq!(
            texts(&at).iter().map(|t| t.chars().count()).sum::<usize>(),
            ARTICLE_MIN_CHARS
        );
        // One character short: not.
        assert_eq!(extract(&paragraphs_of(&[67, 66, 66])), None);
        // Plenty of prose in two paragraphs: not enough paragraphs.
        assert_eq!(extract(&paragraphs_of(&[900, 900])), None);
        assert!(extract(&paragraphs_of(&[900, 900, 30])).is_some());
    }

    #[test]
    fn a_page_with_no_paragraph_tags_still_reads_if_it_has_prose() {
        // Text in a `div` (with `br` breaks) is prose too: a reader that needed `<p>` would fail on
        // half the old web.
        let html = "<body><div id=main>\
        The first block of text is a good deal longer than twenty-five characters.<br><br>\
        The second block of text is also longer than twenty-five characters, easily.<br><br>\
        And the third block of text makes it three, which is what an article needs at least.<br><br>\
        A fourth block, short of cleverness but not short of length at all, for good measure.\
        </div></body>";
        let article = extract(html).expect("prose in a div");
        assert!(article.blocks.len() >= 3, "{article:?}");
    }

    #[test]
    fn text_of_a_blocked_class_is_read_if_nothing_else_is_there() {
        // The only prose is in a `comments` div: the class filter would leave nothing, so the page is
        // read without it rather than given up on.
        let para =
            "A paragraph long enough to count, which says something worth reading about the thing.";
        let html = format!(
            "<body><div class=\"comments\"><p>{para}</p><p>{para} two</p><p>{para} three</p></div></body>"
        );
        assert!(extract(&html).is_some());
    }

    #[test]
    fn title_falls_back_to_the_social_title_then_the_page_title() {
        let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
        let body = para.repeat(3);
        let og = format!(
            "<html><head><title>Page Title | Site</title><meta property=\"og:title\" content=\"Social Title\"></head><body><article>{body}</article></body></html>"
        );
        assert_eq!(extract(&og).unwrap().title, "Social Title");
        let title_only = format!(
            "<html><head><title>  Page   Title </title></head><body><article>{body}</article></body></html>"
        );
        assert_eq!(extract(&title_only).unwrap().title, "Page Title");
        // No title anywhere: the site's name stands in, so the reader tab is never nameless.
        let none = format!("<html><body><article>{body}</article></body></html>");
        assert_eq!(extract(&none).unwrap().title, "harbor.example");
    }

    #[test]
    fn byline_comes_from_the_meta_then_rel_author_then_a_byline_element() {
        let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
        let body = para.repeat(3);
        let page = |head: &str, lead: &str| {
            format!("<html><head>{head}</head><body><article>{lead}{body}</article></body></html>")
        };
        let meta = page(
            "<meta name=\"author\" content=\"Meta Person\">",
            "<a rel=\"author\" href=\"/p\">Rel Person</a><span class=\"byline\">By Class Person</span>",
        );
        assert_eq!(
            extract(&meta).unwrap().byline.as_deref(),
            Some("Meta Person")
        );
        let rel = page(
            "",
            "<a rel=\"author\" href=\"/p\">Rel Person</a><span class=\"byline\">By Class Person</span>",
        );
        assert_eq!(extract(&rel).unwrap().byline.as_deref(), Some("Rel Person"));
        let class = page("", "<span class=\"byline\">By Class Person</span>");
        assert_eq!(
            extract(&class).unwrap().byline.as_deref(),
            Some("By Class Person")
        );
        assert_eq!(extract(&page("", "")).unwrap().byline, None);
    }

    #[test]
    fn a_malformed_page_is_read_as_a_browser_would() {
        let article = extract(MALFORMED).expect("unclosed tags are still an article");
        assert_eq!(article.title, "Mending Nets");
        let texts = texts(&article);
        let at = |needle: &str| texts.iter().position(|t| t.contains(needle));
        let heading = at("How the nets are mended").expect("the heading");
        assert!(matches!(
            article.blocks.get(heading),
            Some(Block::Heading { level: 2, .. })
        ));
        // The misnested `b` and `i` are mended: the words are all there, in one paragraph.
        let first = at("weeks and patience and a great deal of tea").expect("the first paragraph");
        let second = at("The old women keep the tradition").expect("the second");
        let third = at("Machines can knit a net").expect("the third");
        let last = at("The youngest mender is fourteen").expect("the last");
        assert!(heading < first && first < second && second < third && third < last);
        // The link in a paragraph is text: no `href` survives anywhere.
        assert!(texts[third].contains("tear in a different way"));
    }

    #[test]
    fn a_hostile_page_still_reads_as_text() {
        let article = extract(HOSTILE).expect("the hostile page has an article in it");
        assert_eq!(article.title, "A Perfectly Normal Article");
        // The decoded text, with its angle brackets and quotes: it is the renderer's job to escape.
        assert_eq!(
            article.byline.as_deref(),
            Some("Eve \"onmouseover=alert(1)\" Mallory")
        );
        let text = all_text(&article);
        assert!(text.contains("<script>alert('entity')</script>"));
        assert!(text.contains("<img src=x onerror=alert(1)>"));
        assert!(text.contains("anchor with a javascript link"));
        for gone in [
            "injected by script",
            "late script",
            "noscript text",
            "svg text",
            "svg title",
            "must not appear",
            "hidden paragraph",
            "display none paragraph",
            "aria hidden paragraph",
            "tracker.example",
            "javascript:alert('anchor')",
        ] {
            assert!(!text.contains(gone), "{gone} leaked: {text}");
        }
    }

    #[test]
    fn only_http_and_https_images_come_through_resolved_against_the_page() {
        let article = extract(HOSTILE).unwrap();
        let images: Vec<(&str, &str)> = article
            .blocks
            .iter()
            .filter_map(|b| match b {
                Block::Image { src, alt } => Some((src.as_str(), alt.as_str())),
                _ => None,
            })
            .collect();
        // javascript:, data: and ftp: are gone. A relative address is read against the page's URL,
        // and the page's own `<base href>` (an attacker's, here) is not honoured.
        assert_eq!(
            images,
            [
                (
                    "https://harbor.example/2026/pics/relative.png",
                    "relative & \"quoted\" alt"
                ),
                (
                    "https://cdn.example/protocol-relative.png",
                    "protocol relative"
                ),
                ("https://img.example/absolute.png?a=1&b=2", "absolute"),
                (
                    "https://img.example/with-quote.png%22%20onerror=%22alert(1)",
                    "attribute breakout"
                ),
            ]
        );
    }

    #[test]
    fn a_lazy_image_uses_its_data_src_when_src_is_a_placeholder() {
        let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
        let html = format!(
            "<body><article>{para}<img src=\"data:image/gif;base64,R0lGODlhAQABAAAAACw=\" data-src=\"/real.jpg\" alt=\"lazy\">{para}{para}</article></body>"
        );
        let article = extract(&html).unwrap();
        assert!(article.blocks.contains(&Block::Image {
            src: SiteUrl::parse("https://harbor.example/real.jpg").unwrap(),
            alt: "lazy".to_owned(),
        }));
    }

    // ---- bounded input ----------------------------------------------------------------------------

    #[test]
    fn a_page_over_the_html_cap_is_not_read() {
        let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
        let page = |pad: usize| {
            format!(
                "<body><article>{}<!--{}--></article></body>",
                para.repeat(3),
                "x".repeat(pad)
            )
        };
        let used = page(0).chars().count();
        // At the cap: read. One past it: not.
        assert!(extract(&page(MAX_HTML_CHARS - used)).is_some());
        assert_eq!(extract(&page(MAX_HTML_CHARS - used + 1)), None);
    }

    #[test]
    fn an_article_is_cut_at_the_block_and_character_caps() {
        let html = format!(
            "<body><article>{}</article></body>",
            "<p>A paragraph with enough words in it to be counted as prose by the extractor.</p>"
                .repeat(MAX_BLOCKS + 500)
        );
        let article = extract(&html).unwrap();
        assert_eq!(article.blocks.len(), MAX_BLOCKS);
        // One enormous paragraph is cut at the per-block cap.
        let big = format!(
            "<body><article><p>{}</p><p>{}</p><p>{}</p></article></body>",
            "word ".repeat(MAX_BLOCK_CHARS),
            "two ".repeat(60),
            "three ".repeat(60)
        );
        let article = extract(&big).unwrap();
        let first = texts(&article)[0];
        assert!(
            first.chars().count() <= MAX_BLOCK_CHARS,
            "{}",
            first.chars().count()
        );
        assert!(first.starts_with("word word"));
    }

    #[test]
    fn a_hundred_thousand_nested_divs_do_not_overflow_the_stack() {
        on_small_stack(|| {
            let deep = format!(
                "<html><body>{}<p>text</p>{}</body></html>",
                "<div>".repeat(100_000),
                "</div>".repeat(100_000)
            );
            // Nothing to read at the bottom of that: no article, and no crash.
            assert_eq!(extract(&deep), None);
        });
    }

    #[test]
    fn other_deep_pages_do_not_overflow_either() {
        on_small_stack(|| {
            for tag in [
                "span",
                "b",
                "i",
                "a",
                "section",
                "article",
                "table",
                "ul",
                "blockquote",
                "font",
            ] {
                let deep = format!(
                    "<html><body>{}text{}</body></html>",
                    format!("<{tag}>").repeat(100_000),
                    format!("</{tag}>").repeat(100_000)
                );
                let _ = extract(&deep);
            }
            // Unclosed, mismatched and attribute-heavy nesting.
            let _ = extract(&"<div><p><b><i>".repeat(50_000));
            let _ = extract(&"<div class=\"a\" id=\"b\">".repeat(80_000));
            let _ = extract(&"<table><tr><td>".repeat(30_000));
        });
    }

    #[test]
    fn an_article_above_a_deep_tangle_is_still_read() {
        on_small_stack(|| {
            let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
            let page = format!(
                "<html><head><title>Above</title></head><body><article>{}</article>{}</body></html>",
                para.repeat(4),
                "<div>".repeat(100_000)
            );
            let article = extract(&page).expect("the article before the tangle");
            assert_eq!(article.title, "Above");
            assert_eq!(article.blocks.len(), 4);
        });
    }

    #[test]
    fn nesting_up_to_the_depth_cap_is_read() {
        on_small_stack(|| {
            let para = "<p>A paragraph with enough words in it to be counted as prose by the extractor, easily.</p>";
            let depth = MAX_DEPTH - 8;
            let page = format!(
                "<html><body>{}{}{}</body></html>",
                "<div>".repeat(depth),
                para.repeat(3),
                "</div>".repeat(depth)
            );
            assert!(extract(&page).is_some());
        });
    }

    #[test]
    fn junk_never_panics() {
        // A small deterministic fuzz: bytes made into text (invalid UTF-8 is lossily repaired by the
        // caller; a string is what `extract` takes), tags torn in half, NULs, huge attributes.
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let pieces = [
            "<",
            ">",
            "</",
            "<p",
            "<p>",
            "</p>",
            "<div",
            "<a href=\"",
            "\"",
            "'",
            "&",
            "&#",
            "&#x",
            "&amp",
            "&lt;",
            "<!--",
            "-->",
            "<![CDATA[",
            "]]>",
            "<script>",
            "</script>",
            "<style>",
            "<table>",
            "<td>",
            "<svg>",
            "<math>",
            "<template>",
            "<select>",
            "<option>",
            "\0",
            "\u{fffd}",
            "text of a paragraph that goes on a little while",
            "<img src=",
            "<h1>",
            "<pre>",
            "<br>",
        ];
        for _ in 0..300 {
            let mut html = String::new();
            for _ in 0..(next() % 200) {
                let n = usize::try_from(next() % u64::try_from(pieces.len()).unwrap()).unwrap();
                html.push_str(pieces[n]);
            }
            let _ = extract(&html);
        }
        let _ = extract(&format!("<p {}>", "a=\"b\" ".repeat(50_000)));
        let _ = extract(&format!("<p>{}</p>", "&amp;".repeat(100_000)));
    }

    // ---- hostile pages: the time and the memory they may take -----------------------------------

    const PARA: &str =
        "A paragraph of enough characters to be counted as prose by the extractor, yes.";

    /// The shapes a reviewer found that cost a quadratic amount of work, each of about 1.9 million
    /// characters (the cap is 2 million), as `(name, page)`. Each ends with a small article, so a
    /// page that is cut early can still be told from one that was never read.
    fn hostile_shapes() -> Vec<(&'static str, String)> {
        let article = format!("<p>{PARA}</p><p>{PARA}</p><p>{PARA}</p>");
        let n = 1_900_000;
        let mut shapes = Vec::new();
        // One start tag with a hundred thousand distinct attributes: `html5ever` compares each new
        // attribute with every one before it, and no node is made inside a tag.
        let mut s = String::from("<html><body><article><div ");
        let mut i = 0;
        while s.len() < n {
            s.push_str(&format!("a{i}=1 "));
            i += 1;
        }
        s.push_str(&format!(">x</div>{article}</article></body></html>"));
        shapes.push(("one tag with many distinct attributes", s));
        // A hundred thousand inline siblings in one paragraph: one long run of text nodes.
        let mut s = String::from("<html><body><article><p>");
        while s.len() < n {
            s.push_str("<i>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</i>");
        }
        s.push_str(&format!("</p>{article}</article></body></html>"));
        shapes.push(("inline siblings in one run", s));
        shapes.push((
            "spans in one run",
            format!(
                "<html><body><article>{}{article}</article></body></html>",
                "<span>a</span>".repeat(n / 14)
            ),
        ));
        shapes.push((
            "links in one paragraph",
            format!(
                "<html><body><article><p>{}</p>{article}</article></body></html>",
                "<a>x</a>".repeat(n / 8)
            ),
        ));
        shapes.push((
            "bold text in a pre",
            format!(
                "<html><body><article><pre>{}</pre>{article}</article></body></html>",
                "<b>x</b>\n".repeat(n / 9)
            ),
        ));
        // Paragraphs under 500 nested `blockquote`s: none is a container, so each leaf's way up to
        // one is 500 long.
        let mut s = String::from("<html><body>");
        s.push_str(&"<blockquote>".repeat(500));
        while s.len() < n {
            s.push_str("<p>Twenty five or more chars here ok.</p>");
        }
        shapes.push(("leaves under 500 nested blockquotes", s));
        // Text between table rows is foster-parented in front of the table.
        let mut s = String::from("<html><body><article><table>");
        while s.len() < n {
            s.push_str("<b>x</b><i a=1>y</i>");
        }
        shapes.push(("foster parenting", s));
        shapes
    }

    #[test]
    fn the_hostile_shapes_are_read_in_linear_time_with_no_clock_but_one() {
        // The shapes that are the parser's own, not ours, are in the next test: one costs it the
        // square of the tag and only a clock stops it, one costs it the depth of the page for each
        // of its 46,000 tags, in a debug build seconds. These cost *us* the square, and no clock
        // is given: they must be linear by themselves. (Before: 0.3 to 1.1 seconds in a release
        // build, a second to ten in this one.)
        for (name, page) in hostile_shapes() {
            // The shapes that cost the parser itself a square or a depth's worth are the clock's.
            if name == "one tag with many distinct attributes"
                || name == "leaves under 500 nested blockquotes"
            {
                continue;
            }
            let bound = hostile_bound_now();
            let start = Instant::now();
            let _ = extract(&page);
            let took = start.elapsed();
            assert!(took < bound, "{name}: {took:?} (bound {bound:?})");
        }
    }

    #[test]
    fn every_hostile_shape_is_cut_by_a_real_clock_and_still_gives_the_article_it_can() {
        let limit = Duration::from_millis(250);
        for (name, page) in hostile_shapes() {
            let bound = hostile_bound_now();
            let budget = Within::new(limit);
            let article = reader::extract(&page, &base(), &budget);
            let took = budget.start.elapsed();
            // The limit, and what a debug build takes to notice it (a chunk of the parse is the most
            // it is ever late by): far under the seconds the page costs without one.
            assert!(took < bound, "{name}: {took:?} (bound {bound:?})");
            // Where the page has an article after the junk, the junk was either read through (and
            // the article is there) or the clock cut it first (and it is not): never a panic, never
            // a block that is not the page's.
            if let Some(a) = article {
                assert!(a.blocks.len() <= MAX_BLOCKS, "{name}");
            }
        }
    }

    #[test]
    fn one_tag_with_a_hundred_thousand_attributes_is_cut_by_the_clock() {
        // The reviewer's measure: 1.0 MB of distinct attributes in one tag took 1.96 seconds in a
        // release build, 1.9 MB took 6.5; the tokenizer's duplicate check is linear in the tag's
        // attributes so far. A clock is the only thing that can stop it, and it must be able to:
        // after the first chunk the budget is asked before each 4 KB.
        let mut page = String::from("<html><body><article><div ");
        let mut i = 0;
        while page.len() < 1_000_000 {
            page.push_str(&format!("a{i}=1 "));
            i += 1;
        }
        page.push_str(">x</div></article></body></html>");
        // A budget that is spent at once: the parse reads one chunk of 4 KB and stops.
        let start = Instant::now();
        assert_eq!(
            reader::extract(&page, &base(), &Within::new(Duration::ZERO)),
            None
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
    }

    #[test]
    fn many_distinct_attributes_on_many_tags_are_read_and_the_junk_never_panics() {
        // The junk test above repeats one attribute name; these are all different.
        let mut page = String::from("<html><body><article>");
        for i in 0..2_000 {
            page.push_str(&format!("<div a{i}=1 b{i}=2 c{i}=3 class=x{i}>"));
        }
        page.push_str(&"</div>".repeat(2_000));
        let _ = extract(&page);
        let tag: String = (0..5_000).map(|i| format!(" z{i}=\"v{i}\"")).collect();
        let _ = extract(&format!("<html><body><p{tag}>text</p></body></html>"));
    }

    #[test]
    fn a_page_whose_attributes_are_huge_is_read_in_bounded_memory() {
        // The memory side of the reviewer's repro, on the public API: 40,000 blocks after an
        // unclosed `<b>` with fifteen 2,048-character attributes made 1.27 GB of copies. The count
        // that bounds it is tested on the arena (`dom`); here the page is read and the article
        // above the blocks comes out (it is the first three: the page's blocks are capped).
        let big = "x".repeat(2_048);
        let attrs = format!(
            "id=\"{big}\" class=\"{big}\" rel=\"{big}\" name=\"{big}\" property=\"{big}\" \
             content=\"{big}\" src=\"{big}\" data-src=\"{big}\" alt=\"{big}\" style=\"{big}\" \
             role=\"{big}\" type=\"{big}\" itemprop=\"{big}\" aria-hidden=\"{big}\" hidden=\"{big}\""
        );
        let page = format!(
            "<html><body><article><p>{PARA}</p><p>{PARA}</p><p>{PARA}</p><p><b {attrs}>x</p>{}</article></body></html>",
            "<p>x</p>".repeat(40_000)
        );
        let article = extract(&page).expect("the article before the blocks");
        assert!(article.blocks.len() >= 3);
    }

    // ---- rendering --------------------------------------------------------------------------------

    fn article_of(blocks: Vec<Block>) -> Article {
        Article {
            title: "T".to_owned(),
            byline: None,
            blocks,
        }
    }

    /// Every tag in `html`, as (name, attribute names), read the plain way: the renderer escapes `<`
    /// `>` and `"` everywhere, so a `>` always ends a tag.
    fn tags(html: &str) -> Vec<(String, Vec<String>)> {
        let mut out = Vec::new();
        let mut rest = html;
        while let Some(start) = rest.find('<') {
            let after = &rest[start + 1..];
            let end = after.find('>').expect("a tag that never ends");
            let inner = &after[..end];
            rest = &after[end + 1..];
            if inner.starts_with('!') {
                continue;
            }
            let inner = inner.trim_start_matches('/');
            let name_end = inner
                .find(|c: char| c.is_whitespace())
                .unwrap_or(inner.len());
            let name = inner[..name_end].to_owned();
            // Attribute names: the words before an `=`, outside quotes.
            let mut attrs = Vec::new();
            let mut word = String::new();
            let mut quoted = false;
            for c in inner[name_end..].chars() {
                match c {
                    '"' => quoted = !quoted,
                    _ if quoted => {}
                    '=' => {
                        attrs.push(std::mem::take(&mut word));
                    }
                    c if c.is_whitespace() => word.clear(),
                    c => word.push(c),
                }
            }
            out.push((name, attrs));
        }
        out
    }

    /// The tags and attributes the fixed template may use: nothing else is ever in an output.
    fn assert_only_template_markup(html: &str) {
        const TAGS: &[&str] = &[
            "html",
            "head",
            "meta",
            "title",
            "style",
            "body",
            "main",
            "article",
            "header",
            "h1",
            "h2",
            "h3",
            "h4",
            "h5",
            "h6",
            "p",
            "blockquote",
            "ul",
            "ol",
            "li",
            "pre",
            "img",
        ];
        const ATTRS: &[&str] = &[
            "lang",
            "charset",
            "http-equiv",
            "content",
            "name",
            "src",
            "alt",
            "class",
        ];
        for (name, attrs) in tags(html) {
            assert!(
                TAGS.contains(&name.as_str()),
                "tag <{name}> is not in the template"
            );
            for a in attrs {
                assert!(
                    ATTRS.contains(&a.as_str()),
                    "attribute {a} on <{name}> is not in the template"
                );
            }
        }
    }

    #[test]
    fn render_escapes_everything() {
        let article = extract(HOSTILE).unwrap();
        for theme in [ReaderTheme::Auto, ReaderTheme::Light, ReaderTheme::Dark] {
            let html = reader::render(&article, theme);
            assert_only_template_markup(&html);
            // The template's one style element and nothing the page sent.
            assert_eq!(html.matches("<style").count(), 1, "{html}");
            for gone in [
                "<script",
                "<base",
                "<iframe",
                "<form",
                "<a ",
                "href",
                "javascript:",
                "data:",
                "ftp:",
                "tracker.example",
                "evil.example",
                "inline.gif",
                "data-evil",
                "id=\"y\"",
                "onclick",
                "onerror=\"",
                "onmouseover=\"",
                "onload",
                "srcset",
                "style=",
            ] {
                assert!(!html.contains(gone), "{gone} in the output");
            }
            // What was text is text, with every one of & < > " ' written as an entity.
            assert!(
                html.contains("&lt;script&gt;alert(&#39;entity&#39;)&lt;/script&gt;"),
                "{html}"
            );
            assert!(html.contains("&lt;img src=x onerror=alert(1)&gt;"));
            assert!(html.contains("Eve &quot;onmouseover=alert(1)&quot; Mallory"));
            assert!(html.contains(
                "a quote &quot; and an apostrophe &#39; and an ampersand &amp; in the text"
            ));
            // The CSP, the referrer policy and the encoding are in the head.
            assert!(html.contains(
            "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src http: https:; style-src 'unsafe-inline'\">"
        ));
            assert!(html.contains("<meta name=\"referrer\" content=\"no-referrer\">"));
            assert!(html.contains("<meta charset=\"utf-8\">"));
        }
    }

    #[test]
    fn render_writes_each_image_as_one_escaped_tag() {
        let html = reader::render(&extract(HOSTILE).unwrap(), ReaderTheme::Auto);
        let imgs: Vec<&str> = html
            .match_indices("<img ")
            .map(|(i, _)| &html[i..i + html[i..].find('>').unwrap() + 1])
            .collect();
        assert_eq!(imgs.len(), 4, "{imgs:?}");
        for img in imgs {
            // `<img src="URL" alt="ALT">`, and no quote, space or angle bracket inside either value.
            let inner = img
                .strip_prefix("<img src=\"")
                .and_then(|r| r.strip_suffix("\">"))
                .unwrap();
            let (src, alt) = inner.split_once("\" alt=\"").unwrap();
            assert!(src.starts_with("https://"), "{src}");
            for value in [src, alt] {
                assert!(!value.contains(['"', '<', '>']), "{value}");
            }
            assert!(!src.contains(' '));
        }
        assert!(html.contains("src=\"https://img.example/absolute.png?a=1&amp;b=2\""));
    }

    #[test]
    fn render_refuses_an_image_that_is_not_http_or_https() {
        // An `Article` is public data: whoever builds one by hand gets the same rule.
        for src in [
            "file:///etc/passwd",
            "about:blank",
            "emblem://settings",
            "http://a.example/x.png",
        ] {
            let html = reader::render(
                &article_of(vec![Block::Image {
                    src: SiteUrl::parse(src).unwrap(),
                    alt: "a".to_owned(),
                }]),
                ReaderTheme::Auto,
            );
            assert_eq!(html.contains("<img "), src.starts_with("http:"), "{src}");
        }
    }

    #[test]
    fn render_escapes_title_byline_and_every_kind_of_block() {
        let article = Article {
            title: "<b>\"T\" & 'U'</b>".to_owned(),
            byline: Some("<i>by</i> & \"me\"".to_owned()),
            blocks: vec![
                Block::Heading {
                    level: 1,
                    text: "<h>".to_owned(),
                },
                Block::Heading {
                    level: 9,
                    text: "<h9>".to_owned(),
                },
                Block::Paragraph("<p onclick=x>".to_owned()),
                Block::Quote("</blockquote><script>".to_owned()),
                Block::ListItem {
                    ordered: true,
                    text: "&amp;".to_owned(),
                },
                Block::Preformatted("<pre>\n  </pre>".to_owned()),
            ],
        };
        let html = reader::render(&article, ReaderTheme::Light);
        assert_only_template_markup(&html);
        assert!(html.contains("<title>&lt;b&gt;&quot;T&quot; &amp; &#39;U&#39;&lt;/b&gt;</title>"));
        assert!(html.contains("&lt;i&gt;by&lt;/i&gt; &amp; &quot;me&quot;"));
        assert!(html.contains("&lt;p onclick=x&gt;"));
        assert!(html.contains("&lt;/blockquote&gt;&lt;script&gt;"));
        assert!(html.contains("&amp;amp;"));
        assert!(html.contains("&lt;pre&gt;\n  &lt;/pre&gt;"));
        // A page's own `h1` is not a second page title: levels 1 to 6 are written as `h2` to `h6`.
        assert_eq!(html.matches("<h1").count(), 1);
        assert!(html.contains("<h2>&lt;h&gt;</h2>"));
        assert!(html.contains("<h6>&lt;h9&gt;</h6>"));
    }

    #[test]
    fn list_items_are_grouped_into_one_list_each() {
        let li = |ordered, text: &str| Block::ListItem {
            ordered,
            text: text.to_owned(),
        };
        let html = reader::render(
            &article_of(vec![
                li(false, "a"),
                li(false, "b"),
                li(true, "c"),
                paragraph("p"),
                li(true, "d"),
            ]),
            ReaderTheme::Auto,
        );
        assert!(
            html.contains(
                "<ul><li>a</li><li>b</li></ul><ol><li>c</li></ol><p>p</p><ol><li>d</li></ol>"
            ),
            "{html}"
        );
    }

    #[test]
    fn the_theme_is_one_template_with_a_colour_scheme_query() {
        let article = article_of(vec![paragraph("p")]);
        let auto = reader::render(&article, ReaderTheme::Auto);
        let light = reader::render(&article, ReaderTheme::Light);
        let dark = reader::render(&article, ReaderTheme::Dark);
        assert!(auto.contains("prefers-color-scheme: dark"));
        assert!(!light.contains("prefers-color-scheme"));
        assert!(!dark.contains("prefers-color-scheme"));
        assert_ne!(light, dark);
        // The body is the same in all three: only the style differs.
        let body = |h: &str| h[h.find("<body").unwrap()..].to_owned();
        assert_eq!(body(&auto), body(&light));
        assert_eq!(body(&auto), body(&dark));
    }

    #[test]
    fn render_stays_under_the_size_cap() {
        // Every character is one that escapes to five or more: the output must still fit.
        let blocks: Vec<Block> = (0..MAX_BLOCKS)
            .map(|_| Block::Paragraph("&".repeat(MAX_BLOCK_CHARS)))
            .collect();
        let html = reader::render(&article_of(blocks), ReaderTheme::Auto);
        assert!(html.len() <= MAX_RENDERED_BYTES, "{}", html.len());
        assert!(html.contains("&amp;"));
        // And what is written is whole: the output ends with the template's closing tags.
        assert!(html.ends_with("</html>\n"), "{}", &html[html.len() - 40..]);
    }

    #[test]
    fn an_empty_article_renders_a_page() {
        let html = reader::render(&article_of(vec![]), ReaderTheme::Auto);
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("<article>"));
    }
}
