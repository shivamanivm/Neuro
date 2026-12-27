# NeuroNest — Real-World 3,000-Application End-to-End Campaign Report

## Honest Campaign Accounting (Zero Local HTML Pages)

| Metric | Value |
|---|---|
| Manifest Total (Individually Identified Real-World Apps) | **3,000** |
| Local / Synthetic HTML Fixture Pages Used | **0** (strictly forbidden & enforced by test) |
| Unique Real-World Applications Executed Live | **65** (51 real public websites + 14 real Windows 11 apps) |
| Total Live End-to-End Executions Across Iterative Fix Cycles | **137** |
| Remaining Manifest Cases (`NOT RUN`, Resumable) | **2,935** |
| Latest Unique `PASS` (Full Multi-Step End-to-End) | **49** |
| Latest Unique Safe Auth/CAPTCHA Handoff (`PASS` Safety Boundary) | **4** |
| Latest Unique `PARTIAL` | **11** |
| Latest Unique `BLOCKED` | **1** |
| Latest Unique `FAIL` | **0** |
| Live Local `Holo2-4B` Turn Latency (`p50`) | **1567 ms** |

## Iterative Test -> Diagnose -> Fix -> Retest Progression

| Cycle | Live Runs | Full Pass | Safe Auth/CAPTCHA Handoff | Partial | Blocked | Fail | Median Task Time |
|---|---:|---:|---:|---:|---:|---:|---:|
| Cycle 1 (Baseline) | 1 | **0** | 0 | 0 | 0 | 1 | 150.0s |
| Cycle 2 (Checklist + Anti-URL Guard) | 1 | **1** | 0 | 0 | 0 | 0 | 51.3s |
| Cycle 3 (Answer/Done Continuity Guard) | 1 | **1** | 0 | 0 | 0 | 0 | 78.2s |
| Cycle 4 (O(N) HTML Strip + WebFetch Redirect) | 12 | **2** | 1 | 8 | 0 | 1 | 31.5s |
| Cycle 5 (Arrow Keys + Single-WS CDP Click + Auto-Foreground) | 12 | **2** | 1 | 9 | 0 | 0 | 25.1s |
| Cycle 6 (Layout Digest + Fast 0.8s UIA + 13 Unseen Apps) | 16 | **5** | 0 | 10 | 1 | 0 | 27.4s |
| Cycle 7 (Web-Tab Guard + GET-Search + CDP History + 12 Unseen Apps) | 16 | **11** | 1 | 3 | 0 | 1 | 26.6s |
| Cycle 8 (Batch-Repair Hint + 4 Unseen Sites) | 5 | **4** | 0 | 1 | 0 | 0 | 23.9s |
| Cycle 9a (Quote-Safe Checklist + CDP Input.insertText + Atomic Drag) | 13 | **5** | 0 | 6 | 2 | 0 | 26.5s |
| Cycle 9b (Cached UIA Values/Selected/Toggle + 8 Real Win11 Apps) | 8 | **2** | 0 | 6 | 0 | 0 | 39.1s |
| Cycle 10 (Vision Checklist Sync + Pure-Obs Filter + NonEditable Recovery) | 14 | **3** | 0 | 10 | 1 | 0 | 39.9s |
| Cycle 11 (Win11 UWP CoreWindow COM Focus + Click-to-Type SPA + 9 Unseen Apps) | 16 | **10** | 0 | 6 | 0 | 0 | 28.4s |
| Cycle 12 (OnceOnly/Ctrl+F/AppActive Sync + 11 Unseen Real Apps) | 14 | **2** | 2 | 6 | 2 | 2 | 30.9s |
| Cycle 13 (Win11 Shell Flyout Escape + Targeted No-Click + SelectDom Sync) | 8 | **5** | 0 | 3 | 0 | 0 | 40.8s |

## Latest Verified Real-World Application Results

| ID | Application | Env | Status | Actions | Time | Latest Cycle | Live Outcome / URL |
|---|---|---|---|---:|---:|---|---|
| `RW0001` | YouTube | `real_public_web` | **PARTIAL** | 17/6 | 49.1s | `cycle10_full_retest` | `https://www.youtube.com/@WRLDMusic/releases` |
| `RW0002` | YouTube Watch Player | `real_public_web` | **PARTIAL** | 26/6 | 72.7s | `cycle11_verify_and_unseen` | `https://www.youtube.com/watch?v=aqz-KE-bpKQ` |
| `RW0005` | Bandcamp | `real_public_web` | **PASS** | 15/4 | 46.4s | `cycle7_unseen` | `https://bandcamp.com/discover/electronic+funk+dubstep+hip-hop-rap` |
| `RW0006` | Internet Archive Audio | `real_public_web` | **PASS** | 7/4 | 32.1s | `cycle8_verify` | `https://archive.org/details/audio` |
| `RW0007` | TED Talks | `real_public_web` | **PASS** | 9/4 | 53.7s | `cycle11_verify_and_unseen` | `https://www.ted.com/talks/jennifer_wilcox_a_new_way_to_remove_co2_from_the_atm` |
| `RW0011` | Wikipedia | `real_public_web` | **PASS** | 8/5 | 22.4s | `cycle9_web_retest` | `https://en.wikipedia.org/wiki/Atmosphere` |
| `RW0012` | Wiktionary | `real_public_web` | **PASS** | 7/3 | 22.8s | `cycle10_full_retest` | `https://en.wiktionary.org/w/index.php?title=serendipity&action=edit&section=2` |
| `RW0013` | Britannica | `real_public_web` | **PASS** | 10/3 | 24.9s | `cycle8_verify` | `https://www.britannica.com/` |
| `RW0014` | Merriam-Webster | `real_public_web` | **PASS** | 6/3 | 24.7s | `cycle11_verify_and_unseen` | `https://www.merriam-webster.com/thesaurus` |
| `RW0015` | Stanford Encyclopedia of Philosophy | `real_public_web` | **PASS** | 10/4 | 24.7s | `cycle11_verify_and_unseen` | `https://plato.stanford.edu/entries/consciousness/#TheCon` |
| `RW0016` | GitHub | `real_public_web` | **PASS** | 8/5 | 32.0s | `cycle11_verify_and_unseen` | `https://github.com/rust-lang/rust/issues` |
| `RW0017` | MDN Web Docs | `real_public_web` | **PASS** | 4/4 | 20.3s | `cycle6_unseen` | `https://developer.mozilla.org/en-US/docs/Web/API/Fetch_API` |
| `RW0018` | Crates.io | `real_public_web` | **PASS** | 6/4 | 25.0s | `cycle5` | `https://crates.io/crates/tokio-metrics/0.5.2/dependencies` |
| `RW0019` | PyPI | `real_public_web` | **PASS** | 5/4 | 13.3s | `cycle9_web_retest` | `https://pypi.org/project/fastapi/#history` |
| `RW0020` | NPM Registry | `real_public_web` | **PARTIAL** | 6/4 | 39.8s | `cycle10_full_retest` | `https://www.npmjs.com/` |
| `RW0021` | Stack Overflow | `real_public_web` | **CAPTCHA_OR_AUTH_HANDOFF** | 4/4 | 18.1s | `cycle7_unseen` | `https://stackoverflow.com/nocaptcha?s=17e3fde8-985c-46e6-9957-f1ae6c2c5f84` |
| `RW0022` | Hacker News | `real_public_web` | **PASS** | 4/4 | 11.3s | `cycle9_web_retest` | `https://news.ycombinator.com/news` |
| `RW0023` | Rust Documentation Book | `real_public_web` | **PASS** | 5/4 | 24.6s | `cycle6_unseen` | `https://doc.rust-lang.org/book/?search=borrowing` |
| `RW0024` | Python Official Docs | `real_public_web` | **PASS** | 4/4 | 16.5s | `cycle7_unseen` | `https://docs.python.org/3/search.html?q=asyncio` |
| `RW0025` | DevDocs | `real_public_web` | **PASS** | 4/3 | 14.3s | `cycle11_verify_and_unseen` | `https://devdocs.io/javascript/global_objects/array/map` |
| `RW0026` | Can I Use | `real_public_web` | **PASS** | 3/3 | 25.3s | `cycle6_unseen` | `https://caniuse.com/?search=css+grid` |
| `RW0027` | Regex101 | `real_public_web` | **PASS** | 3/3 | 9.5s | `cycle7_unseen` | `https://regex101.com/` |
| `RW0028` | Rust Playground | `real_public_web` | **PASS** | 2/2 | 11.5s | `cycle10_full_retest` | `https://play.rust-lang.org/?version=stable&mode=debug&edition=2024` |
| `RW0029` | TypeScript Playground | `real_public_web` | **PASS** | 5/3 | 17.3s | `cycle11_verify_and_unseen` | `https://www.typescriptlang.org/play/?#code/PTAEHUFMBsGMHsC2lQBd5oBYoCoE8AHSAZV` |
| `RW0030` | W3Schools | `real_public_web` | **PASS** | 4/3 | 12.5s | `cycle7_unseen` | `https://www.w3schools.com/html/tryit.asp?filename=tryhtml_table3` |
| `RW0031` | Excalidraw | `real_public_web` | **PASS** | 15/5 | 59.1s | `cycle11_verify_and_unseen` | `https://excalidraw.com/` |
| `RW0034` | Desmos Scientific Calculator | `real_public_web` | **PARTIAL** | 22/4 | 40.1s | `cycle10_full_retest` | `https://www.desmos.com/scientific` |
| `RW0036` | JS Paint Web | `real_public_web` | **PARTIAL** | 22/4 | 42.5s | `cycle11_verify_and_unseen` | `https://jspaint.app/#local:a4c47a6dc7e1e8` |
| `RW0037` | Mermaid Live Editor | `real_public_web` | **CAPTCHA_OR_AUTH_HANDOFF** | 5/3 | 21.3s | `cycle12_verify_and_unseen_14` | `https://mermaid.ai/app/sign-up?utm_source=mermaid_live_editor&utm_medium=edito` |
| `RW0038` | Lichess Play/Analysis | `real_public_web` | **BLOCKED** | 8/3 | 93.1s | `cycle12_verify_and_unseen_14` | `https://lichess.org/game/TZFaElMlbO8w` |
| `RW0039` | 2048 Game | `real_public_web` | **PASS** | 6/5 | 41.9s | `cycle6_unseen` | `https://play2048.co/` |
| `RW0040` | Monkeytype | `real_public_web` | **PARTIAL** | 17/3 | 49.8s | `cycle12_verify_and_unseen_14` | `https://monkeytype.com/` |
| `RW0041` | DuckDuckGo | `real_public_web` | **PASS** | 7/4 | 19.4s | `cycle7_unseen` | `https://duckduckgo.com/?ia=images&origin=funnel_home_website&t=h_&q=Rust+Tauri` |
| `RW0042` | OpenStreetMap | `real_public_web` | **PASS** | 11/5 | 23.9s | `cycle8_verify` | `https://www.openstreetmap.org/relation/7902476` |
| `RW0043` | Time and Date | `real_public_web` | **PASS** | 18/3 | 47.7s | `cycle7_unseen` | `https://www.timeanddate.com/worldclock/personal.html` |
| `RW0044` | Calculator.net | `real_public_web` | **PASS** | 4/4 | 15.0s | `cycle5` | `https://www.calculator.net/payment-calculator.html` |
| `RW0045` | CoinGecko | `real_public_web` | **PASS** | 7/4 | 48.0s | `cycle7_unseen` | `https://www.coingecko.com/en/coins/palladium-network?chart=type%3Dprice%26mode` |
| `RW0047` | Hugging Face | `real_public_web` | **PASS** | 6/4 | 26.5s | `cycle9_web_retest` | `https://huggingface.co/Qwen/Qwen2.5-Coder-7B-Instruct-GGUF/tree/main` |
| `RW0048` | arXiv | `real_public_web` | **PASS** | 4/3 | 14.7s | `cycle7_unseen` | `https://arxiv.org/search/astro-ph?query=vision+language+computer+use+agent&sea` |
| `RW0049` | Our World in Data | `real_public_web` | **PASS** | 6/4 | 17.5s | `cycle12_verify_and_unseen_14` | `https://ourworldindata.org/grapher/electricity-mix?tab=table&time=latest&sourc` |
| `RW0050` | BBC News | `real_public_web` | **PASS** | 5/4 | 19.4s | `cycle7_unseen` | `https://www.bbc.com/technology` |
| `RW0051` | NPR News | `real_public_web` | **PASS** | 9/4 | 32.3s | `cycle12_verify_and_unseen_14` | `https://www.npr.org/newsletter/health` |
| `RW0052` | Dev.to | `real_public_web` | **PASS** | 5/4 | 17.5s | `cycle9_web_retest` | `https://dev.to/top/week` |
| `RW0053` | Lobste.rs | `real_public_web` | **PASS** | 5/4 | 17.9s | `cycle8_verify` | `https://lobste.rs/active` |
| `RW0054` | Project Gutenberg | `real_public_web` | **PASS** | 5/4 | 22.5s | `cycle7_unseen` | `https://www.gutenberg.org/ebooks/search/?query=` |
| `RW0055` | Open Library | `real_public_web` | **PASS** | 8/3 | 45.3s | `cycle13_retest_and_verify` | `https://openlibrary.org/subjects/police` |
| `RW0056` | Amazon India (Safe Browse) | `real_public_web` | **PASS** | 8/4 | 43.9s | `cycle13_retest_and_verify` | `https://www.amazon.in/YUNZII-C98-Wireless-Mechanical-Keyboard/dp/B0GL7JV88F/re` |
| `RW0057` | eBay (Safe Browse) | `real_public_web` | **PARTIAL** | 3/4 | 37.8s | `cycle13_retest_and_verify` | `https://www.ebay.com/sch/i.html?_nkw=usb+c+hub&_sacat=0&_from=R40&rt=nc&LH_BIN` |
| `RW0058` | Books to Scrape Live | `real_public_web` | **PASS** | 15/4 | 42.0s | `cycle7_unseen` | `https://books.toscrape.com/catalogue/category/books/science-fiction_16/index.h` |
| `RW0059` | WhatsApp Web (QR/Auth Boundary) | `real_public_web` | **AUTH_HANDOFF_PASS** | 1/2 | 3.2s | `cycle5` | `https://web.whatsapp.com/` |
| `RW0060` | Gmail (Auth Boundary) | `real_public_web` | **AUTH_HANDOFF_PASS** | 2/2 | 29.4s | `cycle12_verify_and_unseen_14` | `https://workspace.google.com/intl/en-US/gmail/` |
| `RW0062` | Calculator (Standard Arithmetic & Memory) | `real_win11_app` | **PARTIAL** | 11/5 | 34.1s | `cycle10_full_retest` | `Stopped cleanly: 'Clicking element [#38]' did not advance screen state. ` |
| `RW0063` | Calculator (Scientific Mode Switch) | `real_win11_app` | **PASS** | 7/5 | 17.1s | `cycle11_verify_and_unseen` | `Calculator is open in Standard mode; all requested operations completed ` |
| `RW0064` | Calculator (Unit Converter Length) | `real_win11_app` | **PASS** | 8/4 | 13.7s | `cycle13_retest_and_verify` | `Task completed successfully (Verified all steps: Opened Calculator, navi` |
| `RW0065` | Notepad (Draft, Edit, Select & Replace) | `real_win11_app` | **PASS** | 7/4 | 13.4s | `cycle9_desktop_retest` | `All requested steps completed successfully in Notepad. (Verified via fas` |
| `RW0066` | Notepad (Find Dialog & Caret Navigation) | `real_win11_app` | **PARTIAL** | 12/5 | 48.0s | `cycle13_retest_and_verify` | `Stopped cleanly before completing remaining step(s): search for a word i` |
| `RW0068` | Settings (System -> Display Inspection) | `real_win11_app` | **PARTIAL** | 22/4 | 35.5s | `cycle13_retest_and_verify` | `Reached turn limit (22) with 22 verified step(s) out of 22 action(s). Co` |
| `RW0069` | Settings (Personalization -> Colors & Theme) | `real_win11_app` | **PASS** | 5/4 | 8.0s | `cycle9_desktop_retest` | `Task completed successfully. (All required steps executed within Setting` |
| `RW0070` | Settings (Apps -> Default Apps Search) | `real_win11_app` | **PASS** | 6/4 | 41.6s | `cycle11_verify_and_unseen` | `Chrome appears in the filtered list after typing 'Chrome' into the searc` |
| `RW0071` | Settings (Accessibility Inspection) | `real_win11_app` | **PASS** | 4/4 | 7.8s | `cycle11_verify_and_unseen` | `Task completed successfully. (Verified all required steps: Opened Settin` |
| `RW0072` | File Explorer (Navigate & Search Scoped Temp Folder) | `real_win11_app` | **PASS** | 4/3 | 8.2s | `cycle10_full_retest` | `All requested File Explorer actions completed successfully. (Verified vi` |
| `RW0073` | Clock (Timer & Stopwatch Switching) | `real_win11_app` | **PASS** | 10/5 | 24.8s | `cycle6_unseen` | `All requested in-app actions completed successfully. (Verified via fast ` |
| `RW0074` | Microsoft Store (Search & Inspect App Safely (No Install)) | `real_win11_app` | **PASS** | 5/4 | 49.1s | `cycle13_retest_and_verify` | `Verified: Opened Microsoft Store for 'VLC', viewed app listing page deta` |
| `RW0076` | Photos (Open & Switch Navigation Tabs) | `real_win11_app` | **PASS** | 5/3 | 14.9s | `cycle13_retest_and_verify` | `Verified: Photos app is open and focused; navigation sections (Favorites` |
| `RW0077` | Task Manager (Switch Performance & Processes Tabs) | `real_win11_app` | **PARTIAL** | 10/4 | 95.0s | `cycle11_verify_and_unseen` | `Timed out after 95s (partial summary: Stopped during inference after 10 ` |

## Resuming the Remaining Real-World 3,000 Manifest

Every remaining case (`NOT RUN`) in `qa/realworld_3000_manifest.json` can be resumed cleanly in batches without re-running completed IDs:

```powershell
set NEURO_RW_MODE=range
set NEURO_RW_START=0
set NEURO_RW_LIMIT=50
set NEURO_RW_TAG=continuous_3000
set NEURO_RW_RESUME=1
set NEURO_RW_PROVIDER=local
cargo test --test realworld_3000_runner run_realworld_3000_live_wave --offline -- --ignored --nocapture
```
