// Built from web/src/parts.ts by `bun run build` in web/. Edit that file, not this one.
// AiNKI's custom elements. Each one wraps markup the server already sent,
// so every page works without them; app.js swaps pages in, and the browser
// upgrades whatever elements arrive.
/** True when keys typed at `t` belong to a field, not to the page. */
function typing(t) {
    return t instanceof HTMLElement && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName));
}
/**
 * `<ainki-find>`: the quick find. Opens its dialog with /, Ctrl/Cmd+K, the
 * menu's Find link, or a letter typed anywhere outside a field (not while
 * studying: there letters answer the card). Results are the server's own
 * /find page; only its `#find-results` is swapped in.
 */
class AinkiFind extends HTMLElement {
    dialog = null;
    input = null;
    asking = null;
    active = 0;
    timer = 0;
    connectedCallback() {
        this.dialog = this.querySelector('dialog');
        this.input = this.querySelector('input[type=search]');
        if (!this.dialog || !this.input)
            return;
        const { dialog, input } = this;
        document.addEventListener('keydown', this.onKey);
        document.addEventListener('click', this.onLink);
        input.addEventListener('input', () => {
            clearTimeout(this.timer);
            this.timer = window.setTimeout(() => this.ask(), 80);
        });
        input.addEventListener('keydown', (e) => this.move(e));
        dialog.addEventListener('click', (e) => { if (e.target === dialog)
            dialog.close(); });
        dialog.addEventListener('close', () => { input.value = ''; this.results()?.replaceChildren(); });
    }
    disconnectedCallback() {
        document.removeEventListener('keydown', this.onKey);
        document.removeEventListener('click', this.onLink);
    }
    onKey = (e) => {
        if (e.defaultPrevented || e.isComposing || typing(e.target) || this.blocked())
            return;
        const k = e.key;
        if ((e.ctrlKey || e.metaKey) && !e.altKey && k.toLowerCase() === 'k') {
            e.preventDefault();
            this.open('');
            return;
        }
        if (e.ctrlKey || e.metaKey || e.altKey)
            return;
        if (k === '/') {
            e.preventDefault();
            this.open('');
            return;
        }
        if (k.length === 1 && /\p{L}/u.test(k) && !document.querySelector('main .study')) {
            e.preventDefault();
            this.open(k);
        }
    };
    onLink = (e) => {
        const a = e.target instanceof Element ? e.target.closest('a[href="/find"]') : null;
        if (!a || e.ctrlKey || e.metaKey || e.shiftKey || this.blocked())
            return;
        e.preventDefault();
        this.open('');
    };
    /** Quiet hours block everything, and the key sheet keeps its keys. */
    blocked() {
        return !!document.querySelector('.sleep-wall, .key-sheet:popover-open');
    }
    open(text) {
        const { dialog, input } = this;
        if (!dialog || !input)
            return;
        if (!dialog.open)
            dialog.showModal();
        input.value = text;
        input.focus();
        this.ask();
    }
    results() {
        return this.querySelector('#find-results');
    }
    rows() {
        return [...this.querySelectorAll('#find-results a.row')];
    }
    async ask() {
        const q = this.input?.value.trim() ?? '';
        this.asking?.abort();
        this.asking = new AbortController();
        try {
            const res = await fetch(`/find?q=${encodeURIComponent(q)}`, { signal: this.asking.signal });
            if (!res.ok)
                return;
            const doc = new DOMParser().parseFromString(await res.text(), 'text/html');
            const fresh = doc.querySelector('#find-results');
            if (fresh && q === (this.input?.value.trim() ?? '')) {
                this.results()?.replaceChildren(...fresh.childNodes);
                this.mark(0);
            }
        }
        catch (err) {
            if (!(err instanceof DOMException && err.name === 'AbortError'))
                throw err;
        }
    }
    mark(i) {
        const rows = this.rows();
        if (!rows.length)
            return;
        this.active = (i + rows.length) % rows.length;
        rows.forEach((a, n) => a.classList.toggle('on', n === this.active));
        rows[this.active]?.scrollIntoView({ block: 'nearest' });
    }
    move(e) {
        const back = e.key === 'ArrowUp' || (e.key === 'Tab' && e.shiftKey);
        const on = e.key === 'ArrowDown' || (e.key === 'Tab' && !e.shiftKey);
        // A search field would only clear itself on Esc; here Esc closes.
        if (e.key === 'Escape') {
            e.preventDefault();
            this.dialog?.close();
            return;
        }
        if (on || back) {
            e.preventDefault();
            this.mark(this.active + (on ? 1 : -1));
        }
        else if (e.key === 'Enter') {
            const row = this.rows()[this.active];
            if (row instanceof HTMLAnchorElement) {
                e.preventDefault();
                row.click();
            }
        }
    }
}
/**
 * `<ainki-break seconds="300">`: a break that runs on its own. It counts
 * down and then sends the "keep going" form, so the next card comes back
 * by itself. The end time survives a reload; ending early forgets it.
 */
class AinkiBreak extends HTMLElement {
    static KEY = 'ainki.break';
    tick = 0;
    connectedCallback() {
        const form = document.getElementById('keep-going');
        const length = Number(this.getAttribute('seconds')) * 1000;
        if (!(form instanceof HTMLFormElement) || !(length > 0))
            return;
        form.addEventListener('submit', () => this.forget());
        const saved = this.saved();
        const until = saved && saved.until > Date.now() ? saved.until : Date.now() + length;
        this.store({ until, length });
        this.show(until, length, form);
        this.tick = window.setInterval(() => this.show(until, length, form), 250);
    }
    disconnectedCallback() {
        clearInterval(this.tick);
    }
    saved() {
        try {
            return JSON.parse(sessionStorage.getItem(AinkiBreak.KEY) ?? 'null');
        }
        catch {
            return null;
        }
    }
    store(b) {
        try {
            sessionStorage.setItem(AinkiBreak.KEY, JSON.stringify(b));
        }
        catch { /* storage blocked */ }
    }
    forget() {
        clearInterval(this.tick);
        try {
            sessionStorage.removeItem(AinkiBreak.KEY);
        }
        catch { /* storage blocked */ }
    }
    show(until, length, form) {
        const left = Math.max(0, until - Date.now());
        const s = Math.ceil(left / 1000);
        const clock = this.querySelector('.break-clock');
        const fill = this.querySelector('.break-fill');
        if (clock)
            clock.textContent = `${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
        if (fill)
            fill.style.width = `${(100 - (left / length) * 100).toFixed(2)}%`;
        if (left <= 0) {
            this.forget();
            form.requestSubmit();
        }
    }
}
/** A tag as the server keeps it, or null: the same rule as ainki-core. */
function tagOf(word) {
    const t = word.trim().replace(/^#+/, '').replace(/\/+$/, '');
    if (!t || [...t].length > 200 || !/^[\p{L}\p{N}_\-/]+$/u.test(t) || /^[0-9]+$/.test(t) || t.split('/').includes(''))
        return null;
    return t.toLowerCase();
}
/**
 * `<ainki-tags>`: a tag set, wherever tags are written (Add, a question's
 * page, a doc). The server sends one plain text field (`name="tags"`,
 * words split by spaces) that works without JavaScript; this turns it
 * into chips, each a link to Library with that tag and a button that
 * takes it off, plus a field to add one. Completion comes from the
 * field's datalist of the tags in use. The plain field stays in the form,
 * hidden and kept in step, so the form still says what is sent; it fires
 * `change` whenever the set changes. The server checks every tag again.
 */
class AinkiTags extends HTMLElement {
    field = null;
    add = null;
    list = null;
    tags = [];
    connectedCallback() {
        const field = this.querySelector('input[name=tags]');
        if (!field || this.field)
            return;
        this.field = field;
        this.tags = [...new Set(field.value.split(/[\s,]+/).map(tagOf).filter((t) => t !== null))].sort();
        const list = document.createElement('ul');
        list.className = 'tag-chips';
        const add = document.createElement('input');
        add.type = 'text';
        add.className = 'tag-add';
        add.placeholder = field.placeholder.startsWith('Tags') ? 'Add a tag' : field.placeholder;
        add.setAttribute('aria-label', 'Add a tag');
        add.autocomplete = 'off';
        add.spellcheck = false;
        add.setAttribute('autocapitalize', 'none');
        const options = field.getAttribute('list');
        if (options)
            add.setAttribute('list', options);
        field.hidden = true;
        field.removeAttribute('list');
        this.list = list;
        this.add = add;
        this.append(list, add);
        add.addEventListener('keydown', (e) => {
            if (e.key === 'Enter' || e.key === ',' || (e.key === ' ' && add.value.trim())) {
                // Enter never sends the form from here: a pick from the list may
                // have just taken the word.
                e.preventDefault();
                this.commit();
            }
            else if (e.key === 'Backspace' && add.value === '' && this.tags.length > 0) {
                e.preventDefault();
                this.set(this.tags.slice(0, -1));
            }
            else if (e.key === 'Escape' && add.value) {
                e.stopPropagation();
                add.value = '';
                add.classList.remove('bad');
            }
        });
        add.addEventListener('input', () => {
            add.classList.remove('bad');
            // A pick from the list comes as one change: take it at once.
            if (options && [...document.querySelectorAll(`#${CSS.escape(options)} option`)].some((o) => o.value === add.value))
                this.commit();
        });
        add.addEventListener('blur', () => void this.commit());
        // Sending the form takes what is still typed.
        field.form?.addEventListener('submit', () => void this.commit(), { capture: true });
        this.show();
    }
    show() {
        this.list?.replaceChildren(...this.tags.map((t) => {
            const li = document.createElement('li');
            const a = document.createElement('a');
            a.className = 'tag';
            a.href = `/library?tag=${encodeURIComponent(t)}`;
            a.textContent = t;
            const x = document.createElement('button');
            x.type = 'button';
            x.className = 'tag-off';
            x.setAttribute('aria-label', `Remove the tag ${t}`);
            x.textContent = '×';
            x.addEventListener('click', () => {
                this.set(this.tags.filter((o) => o !== t));
                this.add?.focus();
            });
            li.append(a, x);
            return li;
        }));
    }
    set(next) {
        this.tags = [...new Set(next)].sort();
        if (this.field) {
            this.field.value = this.tags.join(' ');
            this.field.dispatchEvent(new Event('change', { bubbles: true }));
        }
        this.show();
    }
    /** Adds what was typed; a word that isn't a tag stays, marked. */
    commit() {
        const add = this.add;
        if (!add)
            return false;
        const words = add.value.split(/[\s,]+/).filter((w) => w.trim());
        if (words.length === 0)
            return false;
        const good = words.map(tagOf);
        if (good.some((t) => t === null)) {
            add.classList.add('bad');
            return true;
        }
        add.value = '';
        add.classList.remove('bad');
        this.set([...this.tags, ...good]);
        return true;
    }
}
/**
 * `<ainki-schedule>`: the schedule part of a task form. As it changes,
 * the server reads the whole form and answers with the schedule in words
 * and its next days, which replace the preview. Without JavaScript the
 * preview shows the schedule as the page was drawn.
 */
class AinkiSchedule extends HTMLElement {
    timer;
    asked = 0;
    connectedCallback() {
        const form = this.closest('form');
        if (!form || this.timer !== undefined)
            return;
        const later = () => {
            window.clearTimeout(this.timer);
            this.timer = window.setTimeout(() => { this.ask(form); }, 150);
        };
        this.addEventListener('input', later);
        this.addEventListener('change', later);
    }
    ask(form) {
        const body = new URLSearchParams();
        for (const [k, v] of new FormData(form))
            if (typeof v === 'string')
                body.append(k, v);
        const asked = ++this.asked;
        fetch('/tasks/preview', {
            method: 'POST',
            credentials: 'same-origin',
            headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
            body,
        }).then((r) => {
            if (!r.ok)
                throw new Error(`preview: ${r.status}`);
            return r.text();
        }).then((html) => {
            // Only the newest answer counts: an older one may arrive last.
            if (asked !== this.asked)
                return;
            const next = new DOMParser().parseFromString(html, 'text/html').getElementById('schedule-preview');
            const old = this.querySelector('#schedule-preview');
            if (next && old)
                old.replaceWith(next);
        }).catch((e) => {
            // The preview stays as it was; saving still checks the schedule.
            console.warn(e);
        });
    }
}
customElements.define('ainki-find', AinkiFind);
customElements.define('ainki-schedule', AinkiSchedule);
customElements.define('ainki-break', AinkiBreak);
customElements.define('ainki-tags', AinkiTags);
// The ? key shows or hides the key sheet (a popover the ? hint opens too).
document.addEventListener('keydown', (e) => {
    if (e.key !== '?' || e.ctrlKey || e.metaKey || e.altKey || typing(e.target))
        return;
    const sheet = document.getElementById('keys');
    if (!sheet)
        return;
    e.preventDefault();
    sheet.togglePopover();
});
// A module, as the page loads it, so nothing here leaks into the global scope.
export {};
