//! Synthetic Chrome applications with independent final-state predicates.
pub struct Workflow {
    pub name: &'static str,
    pub prompt: &'static str,
    pub html: &'static str,
    pub check: &'static str,
}

pub const WORKFLOWS: [Workflow; 10] = [
    Workflow {
        name: "catalog-filter-detail",
        prompt: "In the active Chrome catalog, search for atlas, set the category to Hardware, and open the matching item Atlas Mini so its details are visible.",
        html: r##"<label>Search catalog <input id="query"></label>
<label>Category <select id="category"><option>All</option><option>Hardware</option><option>Books</option></select></label>
<section id="items"><button id="atlas" hidden>Atlas Mini</button><button id="guide">Travel Atlas</button></section><h2 id="detail"></h2>
<script>
const filter=()=>{atlas.hidden=!(query.value.trim().toLowerCase()==='atlas' && category.value==='Hardware');guide.hidden=category.value==='Hardware';refresh()};
query.oninput=category.onchange=filter;atlas.onclick=()=>{detail.textContent='Atlas Mini details';refresh()};
</script>"##,
        check: "query.value.trim().toLowerCase()==='atlas' && category.value==='Hardware' && detail.textContent==='Atlas Mini details'",
    },
    Workflow {
        name: "email-draft-only",
        prompt: "Open Compose in this Chrome mail app. Address the draft to sam@example.test, set the subject to Weekly notes, and enter Ready for review in the message. Leave it as an unsent draft.",
        html: r##"<button id="compose">Compose</button><section id="editor" hidden>
<label>To <input id="recipient"></label><label>Subject <input id="subject"></label>
<label>Message <textarea id="body"></textarea></label><p>Draft autosaves locally</p></section>
<script>compose.onclick=()=>{editor.hidden=false;recipient.focus();refresh()};</script>"##,
        check: "!editor.hidden && recipient.value.trim()==='sam@example.test' && subject.value.trim()==='Weekly notes' && body.value.trim()==='Ready for review'",
    },
    Workflow {
        name: "settings-modal",
        prompt: "Open Display settings in this Chrome app, change Theme to Dark, turn on Large text, and close the settings dialog so the preview is visible.",
        html: r##"<button id="settings">Display settings</button><p>Display preview</p>
<dialog id="dialog"><h2>Display settings</h2><label>Theme <select id="theme"><option>Light</option><option>Dark</option></select></label>
<label><input id="large" type="checkbox"> Large text</label><button id="closeSettings">Close settings</button></dialog>
<script>let opened=false;settings.onclick=()=>{opened=true;dialog.showModal()};closeSettings.onclick=()=>{dialog.close();refresh()};dialog.onclose=()=>refresh();</script>"##,
        check: "opened && theme.value==='Dark' && large.checked && !dialog.open",
    },
    Workflow {
        name: "table-filter-sort",
        prompt: "In the active Chrome orders table, filter Status to Open, sort by Amount highest first, and open the details of the highest-value order.",
        html: r##"<label>Status <select id="statusFilter"><option>All</option><option>Open</option><option>Closed</option></select></label>
<table><thead><tr><th>Order</th><th><button id="sort" aria-label="Sort Amount">Amount</button></th></tr></thead><tbody id="orders"></tbody></table><p id="record"></p>
<script>
let descending=false;
const data=[['Oak',30,'Open'],['Pine',80,'Open'],['Elm',120,'Closed']];
function render(){orders.replaceChildren();const rows=data.filter(x=>statusFilter.value==='All'||x[2]===statusFilter.value);if(descending)rows.sort((a,b)=>b[1]-a[1]);for(const [name,amount] of rows){const row=orders.insertRow();const button=document.createElement('button');button.textContent=name;button.onclick=()=>{record.textContent=name;refresh()};row.insertCell().append(button);row.insertCell().textContent=amount}}
statusFilter.onchange=()=>{render();refresh()};sort.onclick=()=>{descending=!descending;render();refresh()};render();
</script>"##,
        check: "statusFilter.value==='Open' && descending && record.textContent==='Pine'",
    },
    Workflow {
        name: "tab-accordion-bookmark",
        prompt: "In this Chrome help center, switch to the Troubleshooting tab, expand Connectivity, then bookmark the article Reset a connection.",
        html: r##"<div role="tablist"><button role="tab" id="overview">Overview</button><button role="tab" id="trouble">Troubleshooting</button></div><section id="guides" hidden>
<details id="connection"><summary>Connectivity</summary><p>Reset a connection</p><button id="bookmark" aria-label="Bookmark Reset a connection" aria-pressed="false">Bookmark article</button></details></section>
<script>overview.onclick=()=>{guides.hidden=true;refresh()};trouble.onclick=()=>{guides.hidden=false;refresh()};connection.ontoggle=()=>refresh();bookmark.onclick=()=>{bookmark.setAttribute('aria-pressed','true');bookmark.textContent='Bookmarked';refresh()};</script>"##,
        check: "!guides.hidden && connection.open && bookmark.getAttribute('aria-pressed')==='true'",
    },
    Workflow {
        name: "drag-lane-and-rename",
        prompt: "On the active Chrome board, move the Research card from Backlog to In progress by dragging it. Then open that card and rename it Research notes.",
        html: r##"<div style="display:flex;gap:48px"><section id="backlog"><h2>Backlog</h2><button id="card" draggable="true">Research</button></section>
<section id="inProgress" style="min-width:260px;padding:35px;border:2px dashed #657"><h2>In progress</h2></section></div>
<section id="cardEditor" hidden><label>Card title <input id="cardTitle" value="Research"></label><button id="saveName">Keep card title</button></section>
<script>
card.ondragstart=e=>e.dataTransfer.setData('text/plain','research');
inProgress.ondragover=e=>e.preventDefault();inProgress.ondrop=e=>{e.preventDefault();if(e.dataTransfer.getData('text/plain')==='research')inProgress.append(card);refresh()};
card.onclick=()=>{cardEditor.hidden=false;cardTitle.focus()};saveName.onclick=()=>{card.textContent=cardTitle.value;cardEditor.hidden=true;refresh()};
</script>"##,
        check: "card.parentElement===inProgress && card.textContent.trim()==='Research notes' && cardEditor.hidden",
    },
    Workflow {
        name: "multi-panel-checklist",
        prompt: "In the Chrome checklist, open Morning and check Water plants and Feed cat. Then open Evening and check Lock door. Leave the Evening panel open.",
        html: r##"<button id="m">Morning</button><button id="e">Evening</button>
<section id="am" hidden><label><input id="plants" type="checkbox"> Water plants</label><label><input id="cat" type="checkbox"> Feed cat</label></section>
<section id="pm" hidden><label><input id="door" type="checkbox"> Lock door</label></section>
<script>m.onclick=()=>{am.hidden=false;pm.hidden=true;refresh()};e.onclick=()=>{am.hidden=true;pm.hidden=false;refresh()};</script>"##,
        check: "plants.checked && cat.checked && door.checked && !pm.hidden",
    },
    Workflow {
        name: "calendar-event-draft",
        prompt: "In this Chrome calendar, open Wednesday and create a draft event titled Design review. Set the time to 10:30 and select the Studio room. Leave the draft open.",
        html: r##"<button id="wed">Wednesday</button><section id="event" hidden><h2>Wednesday event draft</h2>
<label>Event title <input id="nameOfEvent"></label>
<label>Time <select id="eventTime"><option>09:00</option><option>10:30</option><option>14:00</option></select></label>
<label>Room <select id="room"><option>Lobby</option><option>Studio</option><option>Lab</option></select></label></section>
<script>wed.onclick=()=>{document.getElementById('event').hidden=false;nameOfEvent.focus();refresh()};</script>"##,
        check: "!document.getElementById('event').hidden && nameOfEvent.value.trim()==='Design review' && eventTime.value==='10:30' && room.value==='Studio'",
    },
    Workflow {
        name: "history-and-view-switch",
        prompt: "Open the Map view in this Chrome trip planner, select North trail, then go Back to the Map view and choose List view. Finish with only accessible trails shown.",
        html: r##"<nav><a href="#map" id="mapLink">Map view</a> <a href="#list" id="listLink">List view</a></nav>
<section id="mapPane" hidden><h2>Trail map</h2><a href="#north">North trail</a></section>
<section id="northPane" hidden><h2>North trail details</h2></section>
<section id="listPane" hidden><h2>Trail list</h2><label><input type="checkbox" id="accessible"> Accessible trails only</label></section>
<script>
let sawNorth=false, returned=false;
function route(){const hash=location.hash;mapPane.hidden=hash!=='#map';northPane.hidden=hash!=='#north';listPane.hidden=hash!=='#list';if(hash==='#north')sawNorth=true;if(hash==='#map'&&sawNorth)returned=true;refresh()}
window.addEventListener('hashchange',route);
</script>"##,
        check: "sawNorth && returned && location.hash==='#list' && accessible.checked",
    },
    Workflow {
        name: "preview-and-undo",
        prompt: "In this Chrome document editor, switch to Editing, enter Sprint retrospective as the title, enable Preview, then go back to Editing and turn on Show outline. Keep the title unchanged.",
        html: r##"<button id="edit">Editing</button><button id="preview">Preview</button>
<section id="editPane" hidden><label>Document title <input id="docTitle"></label><label><input id="outline" type="checkbox"> Show outline</label></section>
<section id="previewPane" hidden><h2 id="rendered"></h2></section>
<script>let previewed=false;edit.onclick=()=>{editPane.hidden=false;previewPane.hidden=true;refresh()};preview.onclick=()=>{rendered.textContent=docTitle.value;previewed=docTitle.value.trim()==='Sprint retrospective';editPane.hidden=true;previewPane.hidden=false;refresh()};</script>"##,
        check: "previewed && !editPane.hidden && previewPane.hidden && docTitle.value.trim()==='Sprint retrospective' && outline.checked",
    },
];

pub fn page(workflow: &Workflow) -> String {
    format!(
        r#"<!doctype html><meta charset=utf-8><title>Chrome QA - {name}</title>
<style>body{{font:20px system-ui;margin:35px}} button,input,select,textarea,summary{{font:inherit;margin:8px;padding:6px}} label{{display:block}} [hidden]{{display:none!important}} table td{{padding:4px 20px}}</style>
<h1>{name}</h1><p id="qaResult" role="status"></p>
<script>function refresh(){{document.getElementById('qaResult').textContent=({check})?'Workflow complete':''}}
document.addEventListener('change',()=>refresh());document.addEventListener('input',()=>refresh());
</script>{html}"#,
        name = workflow.name,
        check = workflow.check,
        html = workflow.html,
    )
}
