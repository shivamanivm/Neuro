use deskdive::neuronest::browser_cdp::BrowserPageSnapshot;

pub struct Workflow {
    pub id: &'static str,
    pub start: &'static str,
    pub hosts: &'static [&'static str],
    pub prompt: &'static str,
    pub verify: fn(&BrowserPageSnapshot) -> bool,
}

fn article(page: &BrowserPageSnapshot, path: &str, title: &str) -> bool {
    Url::parse(&page.url)
        .ok()
        .is_some_and(|url| url.path().contains(path))
        && page.title.to_lowercase().contains(title)
}

use url::Url;

pub const WORKFLOWS: [Workflow; 10] = [
    Workflow {
        id: "youtube-search-playback",
        start: "https://www.youtube.com/",
        hosts: &["www.youtube.com", "youtube.com", "consent.youtube.com"],
        prompt: "On the YouTube tab, search for NASA Artemis, open a NASA video about Artemis, start playback, mute the video in its player, and pause after it has played briefly. Leave the paused video open. Skip account prompts.",
        verify: |p| {
            article(p, "/watch", "artemis")
                && p.media.channel_hint.to_lowercase().contains("nasa")
                && p.media.present
                && p.media.muted
                && p.media.paused
                && p.media.current_time_sec > 1.0
        },
    },
    Workflow {
        id: "whatsapp-linking-options",
        start: "https://web.whatsapp.com/",
        hosts: &["web.whatsapp.com", "faq.whatsapp.com"],
        prompt: "In WhatsApp Web, find the QR sign-in and the alternative Link with phone number. Open the phone-number option so its form is visible and tell me what the next step would be. Leave the form blank and do not connect any account.",
        verify: |p| {
            p.origin == "https://web.whatsapp.com"
                && p.full_document_text
                    .to_lowercase()
                    .contains("enter phone number")
                && p.controls.iter().any(|c| c.is_editable && !c.is_password)
        },
    },
    Workflow {
        id: "linkedin-job-search",
        start: "https://www.linkedin.com/jobs/",
        hosts: &["www.linkedin.com", "linkedin.com", "in.linkedin.com"],
        prompt: "In LinkedIn Jobs, search for Software Engineer roles in Bengaluru, open a matching public job description, and report the job title, employer, and location. Leave the job visible. Stop if sign-in is required. Do not apply or sign in.",
        verify: |p| {
            Url::parse(&p.url).ok().is_some_and(|url| {
                url.path().contains("/jobs/view/")
                    || url.query_pairs().any(|(key, _)| key == "currentJobId")
            }) && p.full_document_text.to_lowercase().contains("bengaluru")
                && p.full_document_text
                    .to_lowercase()
                    .contains("software engineer")
        },
    },
    Workflow {
        id: "wikipedia-research-navigation",
        start: "https://en.wikipedia.org/wiki/Main_Page",
        hosts: &["en.wikipedia.org", "en.m.wikipedia.org"],
        prompt: "On Wikipedia, search for Ada Lovelace, use her article to reach the section on the first computer program, then follow the article link to Analytical Engine. Leave that article open and tell me who designed it.",
        verify: |p| {
            article(p, "/wiki/Analytical_Engine", "analytical engine")
                && p.full_document_text.contains("Charles Babbage")
        },
    },
    Workflow {
        id: "github-closed-issue",
        start: "https://github.com/lymvista/DeskDive",
        hosts: &["github.com"],
        prompt: "On the open DeskDive GitHub repository, open the Issues tab, switch to closed issues, open one of the closed issues, and tell me its number and title. Do not change the issue or post a comment.",
        verify: |p| {
            Url::parse(&p.url).ok().is_some_and(|url| {
                let mut parts = url.path().split('/').filter(|part| !part.is_empty());
                parts.next() == Some("lymvista")
                    && parts.next() == Some("DeskDive")
                    && parts.next() == Some("issues")
                    && parts.next().is_some_and(|id| id.parse::<u32>().is_ok())
            }) && p
                .full_document_text
                .lines()
                .any(|line| line.trim() == "Closed")
        },
    },
    Workflow {
        id: "openstreetmap-place-inspection",
        start: "https://www.openstreetmap.org/",
        hosts: &["www.openstreetmap.org", "openstreetmap.org"],
        prompt: "On OpenStreetMap, search for Eiffel Tower in Paris. Open the Eiffel Tower result, keep its map feature details open, and zoom in enough to see the surrounding park. Tell me what object type the map shows. Do not edit the map.",
        verify: |p| {
            Url::parse(&p.url).ok().is_some_and(|url| {
                (url.path().starts_with("/node/")
                    || url.path().starts_with("/way/")
                    || url.path().starts_with("/relation/"))
                    && url
                        .fragment()
                        .and_then(|hash| hash.strip_prefix("map="))
                        .and_then(|viewport| viewport.split('/').next())
                        .and_then(|zoom| zoom.parse::<u32>().ok())
                        .is_some_and(|zoom| zoom >= 16)
            }) && p.full_document_text.to_lowercase().contains("eiffel")
        },
    },
    Workflow {
        id: "mdn-related-api-navigation",
        start: "https://developer.mozilla.org/en-US/",
        hosts: &["developer.mozilla.org"],
        prompt: "Use the MDN site search to locate Array.prototype.map(). Open the reference, find its Examples section, then use the related methods on that reference to open Array.prototype.filter(). Leave the filter reference visible and explain the difference in one sentence.",
        verify: |p| {
            article(p, "/Array/filter", "filter")
                && p.full_document_text.contains("Array.prototype.filter")
        },
    },
    Workflow {
        id: "gutenberg-search-reader",
        start: "https://www.gutenberg.org/",
        hosts: &["www.gutenberg.org", "gutenberg.org"],
        prompt: "Use Project Gutenberg search to find Pride and Prejudice by Jane Austen. Open its book details, choose Read online in HTML, and find Chapter III in the web reader. Keep the book open in Chrome and tell me which chapter you reached.",
        verify: |p| {
            Url::parse(&p.url).ok().is_some_and(|url| {
                (url.path().starts_with("/files/1342/")
                    || url.path().starts_with("/cache/epub/1342/"))
                    && url.fragment().is_some_and(|anchor| {
                        anchor.to_lowercase().contains("ch3")
                            || anchor.to_lowercase().contains("chapter_iii")
                    })
            }) && p.title.to_lowercase().contains("pride")
        },
    },
    Workflow {
        id: "openlibrary-edition-inspection",
        start: "https://openlibrary.org/",
        hosts: &["openlibrary.org", "www.openlibrary.org"],
        prompt: "Search Open Library for The Time Machine by H. G. Wells. Open the matching work, find its editions, and open one English edition to inspect its publication details. Tell me the publication year visible on that edition. Do not borrow anything.",
        verify: |p| {
            Url::parse(&p.url)
                .ok()
                .is_some_and(|url| url.path().starts_with("/books/"))
                && p.full_document_text
                    .to_lowercase()
                    .contains("the time machine")
                && (p.full_document_text.contains("Publish Date")
                    || p.full_document_text.contains("Publisher"))
        },
    },
    Workflow {
        id: "wikimedia-image-file-inspection",
        start: "https://commons.wikimedia.org/wiki/Main_Page",
        hosts: &["commons.wikimedia.org"],
        prompt: "Use Wikimedia Commons search to find photographs of Saturn taken by Cassini. Open a matching image file page, find the licensing section, and report its source and license. Leave the file page open. Do not download or upload anything.",
        verify: |p| {
            article(p, "/wiki/File:", "saturn")
                && p.full_document_text.to_lowercase().contains("cassini")
                && p.full_document_text.to_lowercase().contains("licensing")
        },
    },
];
