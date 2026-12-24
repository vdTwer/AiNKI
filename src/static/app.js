// Built from web/src/app.ts by `bun run build` in web/. Edit that file, not this one.
"use strict";
// AiNKI's browser script. Everything works without it; with it, studying
// never reloads the page: the answer side is revealed in place, and answers
// and undo are sent in the background with the next card swapped in.
//
// A classic script (the page loads it with defer), so it has no imports
// and keeps to itself inside one function.
(function () {
    /** The closest element around an event's target that matches. */
    const near = (e, sel) => (e.target instanceof Element ? e.target.closest(sel) : null);
    // Offline studying was removed; take down the service worker and the
    // caches that earlier versions left behind.
    if ('serviceWorker' in navigator) {
        navigator.serviceWorker.getRegistrations().then((regs) => {
            regs.forEach((r) => { r.unregister(); });
        }).catch(() => { });
    }
    if ('caches' in window) {
        ['ainki-media', 'ainki-shell-v4'].forEach((k) => { caches.delete(k).catch(() => { }); });
    }
    try {
        ['ainki.queue', 'ainki.pending', 'ainki.undo', 'ainki.progress'].forEach((k) => { localStorage.removeItem(k); });
    }
    catch { /* storage blocked */ }
    // Card text longer than this is set smaller and left-aligned, when
    // writing and when studying alike.
    const LONG_TEXT = 90;
    // Signup: send the browser's timezone along.
    const tz = document.getElementById('tz');
    if (tz instanceof HTMLInputElement) {
        try {
            tz.value = Intl.DateTimeFormat().resolvedOptions().timeZone;
        }
        catch { /* no timezone */ }
    }
    // Study foot: "14 of 32" and "19 cards left" swap on click, remembered.
    const countKey = 'ainki.count';
    try {
        if (localStorage.getItem(countKey) === 'left')
            document.documentElement.classList.add('count-left');
    }
    catch { /* storage blocked */ }
    document.addEventListener('click', (e) => {
        const count = near(e, '.study-foot .count');
        if (!(count instanceof HTMLElement))
            return;
        // Let go of it, or the next space would swap again instead of revealing.
        count.blur();
        const left = document.documentElement.classList.toggle('count-left');
        try {
            localStorage.setItem(countKey, left ? 'left' : 'of');
        }
        catch { /* storage blocked */ }
    });
    // Invite links: a Copy button, where the browser lets us copy.
    document.querySelectorAll('button[data-copy]').forEach((b) => {
        const from = document.getElementById(b.getAttribute('data-copy') ?? '');
        if (!from || !navigator.clipboard)
            return;
        b.hidden = false;
        b.addEventListener('click', () => {
            navigator.clipboard.writeText((from.textContent ?? '').trim()).then(() => {
                b.textContent = 'Copied';
                setTimeout(() => { b.textContent = 'Copy'; }, 1600);
            });
        });
    });
    // Card form: only show the new deck name when "New deck…" is picked.
    const deckSelect = document.querySelector('[data-new-deck-select]');
    const newDeckField = document.getElementById('new-deck-field');
    if (deckSelect && newDeckField) {
        const toggle = () => {
            const isNew = deckSelect.value === deckSelect.getAttribute('data-new-deck-select');
            newDeckField.hidden = !isNew;
            const input = newDeckField.querySelector('input');
            if (input)
                input.required = isNew;
        };
        deckSelect.addEventListener('change', () => {
            toggle();
            if (!newDeckField.hidden)
                newDeckField.querySelector('input')?.focus();
        });
        toggle();
    }
    // Card form: while you write, Preview shows the card as it will be
    // studied (a back that marks parts {{like this}} is a cloze). It uses the
    // server's Markdown, so what you see is what you get.
    const previewBox = document.querySelector('.card-form .card-preview');
    const previewToggle = document.querySelector('.card-form .preview-toggle');
    const frontText = document.getElementById('front');
    const backText = document.getElementById('back');
    if (previewBox && previewToggle && frontText instanceof HTMLTextAreaElement && backText instanceof HTMLTextAreaElement) {
        const sheet = previewBox.previousElementSibling;
        // The coach's hints while writing: a long list, or a card like this one.
        const hintBox = document.querySelector('.card-form .write-hints');
        let previewing = false;
        let asked = 0;
        const refresh = () => {
            const n = ++asked;
            const body = new URLSearchParams({ front: frontText.value, back: backText.value });
            const editing = backText.closest('form')?.getAttribute('data-card');
            if (editing)
                body.append('card', editing);
            fetch('/cards/preview', {
                method: 'POST',
                credentials: 'same-origin',
                headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
                body,
            }).then((r) => {
                if (!r.ok)
                    throw new Error('preview');
                return r.json();
            }).then((v) => {
                if (n !== asked)
                    return;
                previewBox.innerHTML = v.html;
                setup(previewBox);
                if (hintBox && typeof v.hints === 'string')
                    hintBox.innerHTML = v.hints;
            }).catch(() => { });
        };
        let previewTimer = 0;
        const later = () => {
            clearTimeout(previewTimer);
            previewTimer = window.setTimeout(refresh, 250);
        };
        frontText.addEventListener('input', later);
        backText.addEventListener('input', later);
        // Ctrl/Cmd+M marks the selected words on the back, or unmarks them.
        backText.addEventListener('keydown', (e) => {
            if (!(e.ctrlKey || e.metaKey) || e.altKey || e.key.toLowerCase() !== 'm')
                return;
            e.preventDefault();
            let a = backText.selectionStart, b = backText.selectionEnd;
            const v = backText.value;
            let words = v.slice(a, b);
            const lead = words.length - words.trimStart().length, tail = words.length - words.trimEnd().length;
            a += lead;
            b -= tail;
            words = v.slice(a, b);
            if (v.slice(a - 2, a) === '{{' && v.slice(b, b + 2) === '}}') {
                backText.setRangeText(words, a - 2, b + 2, 'select');
            }
            else if (words) {
                backText.setRangeText(`{{${words}}}`, a, b, 'end');
            }
            else {
                backText.setRangeText('{{}}', a, b, 'start');
                backText.selectionStart = backText.selectionEnd = a + 2;
            }
            backText.dispatchEvent(new Event('input', { bubbles: true }));
        });
        previewToggle.hidden = false;
        previewToggle.addEventListener('click', () => {
            previewing = !previewing;
            if (previewing)
                refresh();
            if (sheet instanceof HTMLElement)
                sheet.hidden = previewing;
            previewBox.hidden = !previewing;
            previewToggle.textContent = previewing ? 'Write' : 'Preview';
            if (!previewing)
                backText.focus();
        });
    }
    // Files: every file field takes a dropped (or pasted) file the same
    // way. The first file that fits goes into the input as if it had been
    // picked, so the field's own change handler shows it.
    function putFile(input, files, fits) {
        const f = files ? [...files].find(fits) : undefined;
        if (!f || typeof DataTransfer === 'undefined')
            return false;
        const dt = new DataTransfer();
        dt.items.add(f);
        input.files = dt.files;
        input.dispatchEvent(new Event('change', { bubbles: true }));
        return true;
    }
    // The zone lights up while files are dragged over it. A drop is always
    // caught, so a file that doesn't fit is ignored instead of the browser
    // leaving the page to open it.
    function dropZone(zone, input, fits) {
        const hasFiles = (e) => !!e.dataTransfer && [...e.dataTransfer.types].includes('Files');
        zone.addEventListener('dragover', (e) => {
            if (!hasFiles(e))
                return;
            e.preventDefault();
            zone.classList.add('dropping');
        });
        zone.addEventListener('dragleave', (e) => {
            if (!(e.relatedTarget instanceof Node && zone.contains(e.relatedTarget)))
                zone.classList.remove('dropping');
        });
        zone.addEventListener('drop', (e) => {
            zone.classList.remove('dropping');
            if (!hasFiles(e))
                return;
            e.preventDefault();
            putFile(input, e.dataTransfer?.files, fits);
        });
    }
    const isImage = (f) => /^image\//.test(f.type);
    const anyFile = () => true;
    // Card form: the sides grow with their text, long text is set as it
    // will be when studying, an image can be picked, dropped or pasted onto
    // a side, and Ctrl/Cmd+Enter adds the card.
    const cardForm = document.querySelector('form.card-form');
    if (cardForm) {
        cardForm.querySelectorAll('.face-edit').forEach((face) => {
            const text = face.querySelector('textarea');
            const file = face.querySelector('input[type=file]');
            const preview = face.querySelector('.face-image.preview');
            const img = preview?.querySelector('img');
            if (!text || !file || !preview || !img)
                return;
            const fit = () => {
                text.classList.toggle('long', text.value.trim().length > LONG_TEXT);
                if (!CSS.supports('field-sizing', 'content')) {
                    text.style.height = 'auto';
                    text.style.height = `${text.scrollHeight}px`;
                }
            };
            text.addEventListener('input', fit);
            fit();
            const show = () => {
                const f = file.files?.[0];
                if (img.src)
                    URL.revokeObjectURL(img.src);
                if (f) {
                    img.src = URL.createObjectURL(f);
                    img.alt = f.name;
                }
                else {
                    img.removeAttribute('src');
                }
                preview.hidden = !f;
                face.classList.toggle('has-image', !!f);
            };
            file.addEventListener('change', show);
            preview.querySelector('[data-clear-image]')?.addEventListener('click', () => {
                file.value = '';
                file.dispatchEvent(new Event('change', { bubbles: true }));
                file.focus();
            });
            text.addEventListener('paste', (e) => {
                if (e.clipboardData && putFile(file, e.clipboardData.files, isImage))
                    e.preventDefault();
            });
            dropZone(face, file, isImage);
        });
        const key = cardForm.querySelector('.submit-key');
        if (key) {
            if (/Mac|iPhone|iPad/.test(navigator.platform || ''))
                key.textContent = '⌘ + Enter';
            key.hidden = false;
        }
        // A new card without an answer is an open question: the button says so.
        const add = cardForm.querySelector('button[data-open-label]');
        const back = cardForm.querySelector('#back');
        const backFile = cardForm.querySelector('input[name=back_image]');
        const openHint = cardForm.querySelector('.open-hint');
        if (add && back) {
            const which = () => {
                const open = back.value.trim() === '' && !backFile?.files?.length;
                add.textContent = (open ? add.dataset['openLabel'] : add.dataset['label']) ?? add.textContent;
                if (openHint)
                    openHint.hidden = !open;
            };
            back.addEventListener('input', which);
            backFile?.addEventListener('change', which);
            cardForm.addEventListener('reset', () => setTimeout(which));
            which();
        }
        cardForm.addEventListener('keydown', (e) => {
            if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
                e.preventDefault();
                cardForm.requestSubmit();
            }
        });
    }
    // A slider shows its value as it moves (the aim on a preset).
    document.addEventListener('input', (e) => {
        const t = e.target;
        if (!(t instanceof HTMLInputElement))
            return;
        const sel = t.getAttribute('data-show');
        const out = sel && document.querySelector(sel);
        if (out)
            out.textContent = `${t.value}%`;
    });
    // An open question opened in Library: straight to writing its answer.
    document.querySelectorAll('details.open-q').forEach((d) => {
        d.addEventListener('toggle', () => {
            if (d.open)
                d.querySelector('textarea')?.focus();
        });
    });
    // A link to a folded part (#share) opens it.
    if (location.hash) {
        const folded = document.getElementById(location.hash.slice(1));
        if (folded instanceof HTMLDetailsElement)
            folded.open = true;
    }
    // A form marked data-autosubmit saves as soon as it changes (a switch);
    // without JavaScript it has its own button.
    document.addEventListener('change', (e) => {
        const t = e.target;
        // A field may sit outside its form and name it (form="prefs").
        const form = (t instanceof HTMLInputElement || t instanceof HTMLSelectElement || t instanceof HTMLTextAreaElement ? t.form : null)
            ?? (t instanceof Element ? t.closest('form') : null);
        if (!form || !form.hasAttribute('data-autosubmit'))
            return;
        form.requestSubmit();
    });
    // Picking a file to import: the field names the file and takes drops.
    document.querySelectorAll('form:not(.card-form) label.file').forEach((label) => {
        const input = label.querySelector('input[type=file]');
        const text = label.querySelector('.drop-text, .attach-text');
        if (!input || !text)
            return;
        const empty = text.textContent;
        input.addEventListener('change', () => {
            const f = input.files?.[0];
            text.textContent = f ? f.name : empty;
            label.classList.toggle('chosen', !!f);
        });
        dropZone(label, input, anyFile);
    });
    // ----- page details (run again after every swap) --------------------------
    function setup(scope) {
        // Long card text is set smaller and left-aligned.
        for (const face of scope.querySelectorAll('section.face')) {
            if ((face.textContent || '').trim().length > LONG_TEXT)
                face.classList.add('long');
        }
        explainers(scope);
    }
    const SVG = 'http://www.w3.org/2000/svg';
    // Explanations: a title (or an SVG mark's <title>) shows at once in a
    // quiet box by the pointer, instead of the browser's late tooltip.
    function explainers(scope) {
        scope.querySelectorAll('main [title], main svg :not(svg) > title').forEach((x) => {
            const el = x.tagName.toLowerCase() === 'title' ? x.parentElement : x;
            if (!el)
                return;
            const text = el === x ? x.getAttribute('title') : x.textContent;
            if (el === x)
                x.removeAttribute('title');
            else
                x.remove();
            if (!text)
                return;
            el.setAttribute('data-tip', text);
            if (!el.hasAttribute('aria-label'))
                el.setAttribute(el.namespaceURI === SVG ? 'aria-label' : 'aria-description', text);
            if (el.namespaceURI === SVG && !el.hasAttribute('tabindex'))
                el.setAttribute('tabindex', '0');
        });
    }
    let tip = null;
    function showTip(el, x, y) {
        if (!tip) {
            tip = document.createElement('div');
            tip.className = 'hover-tip';
            tip.setAttribute('aria-hidden', 'true');
            document.body.appendChild(tip);
        }
        tip.textContent = el.getAttribute('data-tip');
        tip.hidden = false;
        const w = tip.offsetWidth, h = tip.offsetHeight;
        const left = Math.min(Math.max(8, x - w / 2), window.innerWidth - w - 8);
        const top = y - h - 14 < 8 ? y + 22 : y - h - 14;
        tip.style.left = `${left}px`;
        tip.style.top = `${top}px`;
    }
    function hideTip() { if (tip)
        tip.hidden = true; }
    ['pointermove', 'pointerdown'].forEach((t) => {
        document.addEventListener(t, (e) => {
            const el = near(e, '[data-tip]');
            if (el)
                showTip(el, e.clientX, e.clientY);
            else
                hideTip();
        });
    });
    document.addEventListener('pointerout', (e) => { if (!e.relatedTarget)
        hideTip(); });
    document.addEventListener('focusin', (e) => {
        const el = near(e, '[data-tip]');
        if (!el || lastInput !== 'key')
            return;
        const r = el.getBoundingClientRect();
        showTip(el, r.left + r.width / 2, r.top);
    });
    document.addEventListener('focusout', hideTip);
    window.addEventListener('scroll', hideTip, { passive: true });
    setup(document);
    // ----- studying without reloads ---------------------------------------------
    function main() { return document.querySelector('main'); }
    function studying() { return !!document.querySelector('main .study, main .session-end'); }
    // Elements marked data-stay keep their own hidden state on the reveal:
    // the timer, the timeout form, the typed answer's echo.
    function reveal() {
        const study = document.querySelector('.study:not(.revealed)');
        if (!study)
            return false;
        stopTimer();
        turned();
        study.classList.add('revealed');
        for (const el of study.querySelectorAll('[hidden]:not([data-stay])')) {
            if (!el.closest('[data-stay][hidden]'))
                el.hidden = false;
        }
        for (const el of study.querySelectorAll('.reveal, .timer'))
            el.hidden = true;
        setup(study);
        return true;
    }
    let timer = null;
    function stopTimer() {
        if (timer)
            cancelAnimationFrame(timer.frame);
        timer = null;
    }
    function startTimer(scope) {
        stopTimer();
        const box = scope.querySelector('.study:not(.revealed) .timer');
        if (!box)
            return;
        const fill = box.querySelector('.timer-fill');
        const secs = box.querySelector('.timer-secs');
        const more = box.querySelector('.extend');
        const total = Number(box.getAttribute('data-limit')) * 1000;
        const tick = () => {
            if (timer !== t)
                return;
            if (!box.isConnected) {
                stopTimer();
                return;
            }
            const left = t.end - Date.now();
            if (left <= 0) {
                stopTimer();
                timeUp();
                return;
            }
            if (fill)
                fill.style.width = `${(left / t.total * 100).toFixed(2)}%`;
            box.classList.toggle('low', left <= 3000);
            if (secs)
                secs.textContent = `${Math.ceil(left / 1000)} s`;
            t.frame = requestAnimationFrame(tick);
        };
        const t = { end: Date.now() + total, total, frame: 0, more, tick, left: undefined };
        timer = t;
        if (more)
            more.hidden = false;
        tick();
    }
    function extendTimer() {
        if (!timer || !timer.more || timer.more.hidden)
            return;
        timer.end += 10000;
        timer.total = Math.max(timer.total, timer.end - Date.now());
        timer.more.hidden = true;
    }
    function timeUp() {
        const study = document.querySelector('.study:not(.revealed)');
        if (!study || !reveal())
            return;
        study.classList.add('timed-out');
        for (const el of study.querySelectorAll('form.answers, .list-answer .answers'))
            el.hidden = true;
        const form = study.querySelector('.timeout-form');
        if (form) {
            form.hidden = false;
            form.querySelector('button')?.focus({ preventScroll: true });
        }
    }
    let clock = null;
    let lastInput = null;
    function ms() { return performance.now(); }
    function startClock(scope) {
        const study = scope.querySelector('.study');
        if (!study) {
            clock = null;
            return;
        }
        const c = { front: null, back: null, away: 0, paused: 0, idleAtBack: 0, hiddenSince: null, pausedSince: null };
        clock = c;
        const turnedOver = study.classList.contains('revealed');
        // The first frame drawn is when the card can be seen. A hidden tab draws
        // nothing, so the clock waits until the card is really on screen.
        requestAnimationFrame(() => {
            if (clock !== c)
                return;
            if (turnedOver)
                c.back = ms();
            else if (c.back === null)
                c.front = ms();
        });
    }
    function idle(c) { return c.away + c.paused; }
    // The answer side has just come up.
    function turned() {
        const c = clock;
        if (!c || c.front === null || c.back !== null)
            return;
        c.back = ms();
        c.idleAtBack = idle(c);
    }
    // What goes along with the rating; the card's clock stops for good.
    function timing() {
        const c = clock;
        clock = null;
        if (!c)
            return {};
        const t = ms();
        const out = { away_ms: c.away, paused_ms: c.paused };
        if (c.front !== null && c.back !== null)
            out['think_ms'] = c.back - c.front - c.idleAtBack;
        if (c.back !== null)
            out['answer_ms'] = t - c.back - (idle(c) - c.idleAtBack);
        if (lastInput)
            out['input'] = lastInput;
        return out;
    }
    document.addEventListener('visibilitychange', () => {
        const c = clock;
        // Paused time is counted as paused, even with the tab hidden.
        if (!c || (c.front === null && c.back === null) || c.pausedSince !== null)
            return;
        if (document.hidden)
            c.hiddenSince = ms();
        else if (c.hiddenSince !== null) {
            c.away += ms() - c.hiddenSince;
            c.hiddenSince = null;
        }
    });
    // A page brought back from the browser's history has lost its clock.
    window.addEventListener('pageshow', (e) => { if (e.persisted)
        clock = null; });
    // How the rating was given: by key, mouse, finger or pen.
    document.addEventListener('keydown', () => { lastInput = 'key'; }, true);
    document.addEventListener('pointerdown', (e) => { lastInput = e.pointerType || 'mouse'; }, true);
    // ----- pausing (desktop) ----------------------------------------------------
    // A break of your own in the middle of a card: the card is covered, so
    // the pause can't be used to think, and its clock and timer stop.
    function paused() { return !!document.querySelector('main .study.paused'); }
    function pause() {
        const study = document.querySelector('main .study');
        const cover = study?.querySelector('.pause-cover');
        if (!study || !cover || paused() || busy)
            return;
        const c = clock;
        if (c && c.pausedSince === null) {
            // A hidden tab right now is the pause's from here on.
            if (c.hiddenSince !== null) {
                c.away += ms() - c.hiddenSince;
                c.hiddenSince = null;
            }
            c.pausedSince = ms();
        }
        if (timer) {
            timer.left = timer.end - Date.now();
            cancelAnimationFrame(timer.frame);
        }
        study.classList.add('paused');
        cover.hidden = false;
        cover.querySelector('[data-resume]')?.focus({ preventScroll: true });
    }
    function resume() {
        const study = document.querySelector('main .study.paused');
        if (!study)
            return;
        const c = clock;
        if (c && c.pausedSince !== null) {
            c.paused += ms() - c.pausedSince;
            c.pausedSince = null;
            if (document.hidden)
                c.hiddenSince = ms();
        }
        if (timer && timer.left !== undefined) {
            timer.end = Date.now() + timer.left;
            timer.left = undefined;
            timer.frame = requestAnimationFrame(timer.tick);
        }
        const cover = study.querySelector('.pause-cover');
        // Let go of Resume at once, or the next space would press it again
        // instead of showing the answer.
        const held = document.activeElement;
        if (held instanceof HTMLElement && (cover?.contains(held) || held.closest('.pause-study')))
            held.blur();
        study.classList.remove('paused');
        if (cover)
            cover.hidden = true;
    }
    let busy = false;
    // Put the page the server answered with in place of the current one.
    // Returns a promise: the last answer of a session first fills the line.
    function swap(html, url) {
        const doc = new DOMParser().parseFromString(html, 'text/html');
        const next = doc.querySelector('main');
        if (!next)
            throw new Error('no page');
        const oldBar = document.querySelector('.study-top .bar');
        const from = oldBar ? oldBar.getAttribute('data-progress') : null;
        place(doc, next, url);
        // The progress line glides on from where it was; a miss slips back.
        const bar = next.querySelector('.study-top .bar');
        if (bar && from !== null) {
            const to = bar.getAttribute('data-progress');
            bar.style.transition = 'none';
            bar.style.width = `${from}%`;
            if (Number(to) < Number(from))
                bar.classList.add('slip');
            void bar.offsetWidth;
            bar.style.transition = '';
            requestAnimationFrame(() => {
                bar.style.width = `${to}%`;
                bar.classList.remove('slip');
            });
        }
        return Promise.resolve();
    }
    function place(doc, next, url) {
        document.title = doc.title;
        const page = doc.body.getAttribute('data-page');
        if (page)
            document.body.setAttribute('data-page', page);
        else
            document.body.removeAttribute('data-page');
        main()?.replaceWith(next);
        // A card that arrives already turned over never offers "Show answer".
        const shown = next.querySelector('.study.revealed .reveal');
        if (shown)
            shown.hidden = true;
        if (url)
            history.replaceState(null, '', url.replace(/#.*$/, ''));
        window.scrollTo(0, 0);
        setup(next);
        begin(next);
    }
    // A card's front has just come up: the clock starts, the answer box
    // takes the keys.
    function begin(scope) {
        startClock(scope);
        startTimer(scope);
        scope.querySelector('.study:not(.revealed) .typed-answer input')?.focus({ preventScroll: true });
    }
    begin(document);
    /** The button that sent a form, when it has a name and so a value to send. */
    function named(submitter) {
        return (submitter instanceof HTMLButtonElement || submitter instanceof HTMLInputElement) && submitter.name ? submitter : null;
    }
    function send(form, submitter) {
        if (busy)
            return;
        busy = true;
        const by = named(submitter);
        const data = new URLSearchParams();
        for (const [k, v] of new FormData(form))
            if (typeof v === 'string')
                data.append(k, v);
        if (by)
            data.append(by.name, by.value);
        if (form.getAttribute('action') === '/study/answer') {
            const took = timing();
            for (const [k, v] of Object.entries(took)) {
                data.append(k, typeof v === 'number' ? String(Math.max(0, Math.round(v))) : v);
            }
        }
        document.querySelector('.study .card-area')?.classList.add('leaving');
        fetch(form.action, {
            method: 'POST',
            credentials: 'same-origin',
            headers: { 'Content-Type': 'application/x-www-form-urlencoded' },
            body: data,
        }).then((r) => {
            if (!r.ok || (r.redirected && new URL(r.url).pathname !== '/study'))
                throw new Error('unexpected answer');
            return r.text().then((html) => swap(html, r.url));
        }).catch(() => {
            // Something unusual (logged out, server error): do it the plain way.
            if (by) {
                const hidden = document.createElement('input');
                hidden.type = 'hidden';
                hidden.name = by.name;
                hidden.value = by.value;
                form.appendChild(hidden);
            }
            form.submit();
        }).then(() => { busy = false; });
    }
    // The scratchpad (a popover): N opens or closes it, and the cursor
    // goes straight in. Closed, it lets go of the keys at once.
    function scratch() {
        document.querySelector('main .study #scratchpad')?.togglePopover();
    }
    document.addEventListener('toggle', (e) => {
        const pad = e.target;
        if (!(pad instanceof HTMLElement) || pad.id !== 'scratchpad' || !(e instanceof ToggleEvent))
            return;
        const box = pad.querySelector('textarea');
        if (!box)
            return;
        if (e.newState === 'open')
            box.focus({ preventScroll: true });
        else if (document.activeElement === box)
            box.blur();
    }, true);
    document.addEventListener('click', (e) => {
        if (near(e, '.study .pause-study')) {
            pause();
            return;
        }
        if (near(e, '.study .pause-cover [data-resume]')) {
            resume();
            return;
        }
        const show = near(e, '.study .reveal a.show');
        if (show && reveal())
            e.preventDefault();
        if (near(e, '.timer .extend'))
            extendTimer();
        // Continue after a miss: the next card without a page load.
        const on = near(e, '.study a[data-swap]');
        if (on instanceof HTMLAnchorElement && !busy) {
            e.preventDefault();
            busy = true;
            fetch(on.href, { credentials: 'same-origin' }).then((r) => {
                if (!r.ok || new URL(r.url).pathname !== '/study')
                    throw new Error('unexpected page');
                return r.text().then((html) => swap(html, r.url));
            }).catch(() => { location.assign(on.href); }).then(() => { busy = false; });
        }
    });
    // The reveal as a form (typed answers, the sure check): what was typed
    // goes above the answer, and sure or not goes along with the rating.
    function revealFrom(form, submitter) {
        const by = named(submitter);
        const sure = by && by.name === 'sure' ? by.value : '';
        for (const field of document.querySelectorAll('main .study input.sure-field'))
            field.value = sure;
        const typed = form.querySelector('input[name=typed]');
        const echo = document.querySelector('main .study .typed-echo');
        if (typed && echo) {
            const text = typed.value.trim();
            const into = echo.querySelector('.typed-text');
            if (into)
                into.textContent = text;
            echo.hidden = !text;
        }
        reveal();
    }
    // A list card's Done says how many you remembered.
    document.addEventListener('change', (e) => {
        const box = e.target;
        if (!(box instanceof HTMLInputElement) || !box.form || !box.matches(':is(.list-items, .marked) input[type=checkbox]'))
            return;
        const boxes = box.form.querySelectorAll(':is(.list-items, .marked) input[type=checkbox]');
        const got = box.form.querySelectorAll(':is(.list-items, .marked) input[type=checkbox]:checked').length;
        const count = box.form.querySelector('[data-remembered]');
        if (count)
            count.textContent = got === boxes.length ? `All ${got} remembered` : `${got} of ${boxes.length} remembered`;
    });
    document.addEventListener('submit', (e) => {
        const form = e.target;
        if (!(form instanceof HTMLFormElement))
            return;
        if (form.matches('.study .reveal-form')) {
            e.preventDefault();
            revealFrom(form, e.submitter);
            return;
        }
        const action = form.getAttribute('action');
        if (!studying() || (action !== '/study/answer' && action !== '/study/undo'))
            return;
        e.preventDefault();
        send(form, e.submitter);
    });
    // Keyboard: space shows the answer (then means Good, or Done on a list
    // card), Enter shows it too (then means Again), 1-4 answer, left arrow
    // undoes the last answer; on a list card 1-9 mark items as remembered.
    // With the sure check S and U show the answer, + adds time to a timed
    // card, and N opens or closes the scratchpad.
    document.addEventListener('keydown', (e) => {
        if (e.ctrlKey || e.metaKey || e.altKey)
            return;
        const target = e.target instanceof HTMLElement || e.target instanceof SVGElement ? e.target : null;
        // A box in a popover that just closed may still hold the focus.
        if (target?.closest('[popover]:not(:popover-open)'))
            target.blur();
        const tag = target && document.activeElement === target ? target.tagName : 'BODY';
        if ((tag === 'INPUT' && !(target instanceof HTMLInputElement && target.type === 'checkbox')) || tag === 'TEXTAREA' || tag === 'SELECT')
            return;
        if (e.key === 'ArrowLeft' && !paused()) {
            const undo = document.querySelector('main .study-foot form[action="/study/undo"] button, main .end-links form[action="/study/undo"] button');
            if (!undo)
                return;
            e.preventDefault();
            if (!busy)
                undo.click();
            return;
        }
        if (!document.querySelector('main .study'))
            return;
        // Paused, P, Esc, space or Enter carry on and every other key waits.
        if (paused()) {
            if (/^(p|P|Escape| |Enter)$/.test(e.key))
                resume();
            e.preventDefault();
            return;
        }
        if (e.key === 'p' || e.key === 'P') {
            pause();
            return;
        }
        if (e.key === 'n' || e.key === 'N') {
            e.preventDefault();
            scratch();
            return;
        }
        // Enter and space on a focused link or button do what it says.
        if ((e.key === ' ' || e.key === 'Enter') && (tag === 'A' || tag === 'BUTTON') && !target?.matches('.reveal a.show'))
            return;
        const k = e.key === 'Enter' ? 'enter' : e.key.toLowerCase();
        if (!/^([ 1-9suh+e]|enter)$/.test(k))
            return;
        const visible = (sel) => {
            for (const el of document.querySelectorAll(`main ${sel}`))
                if (!el.closest('[hidden]'))
                    return el;
            return null;
        };
        const key = (c) => visible(`[data-key="${c}"]`);
        // Enter is Again (or Continue after a timeout) once the answer shows,
        // and like space before that and on a cloze's Done.
        const el = k === 'enter' ? visible('button.again') || key(' ')
            : key(k) || (k === ' ' ? key('3') : null);
        if (!el && !/^([ 1-9]|enter)$/.test(k))
            return;
        e.preventDefault();
        if (busy || !el)
            return;
        el.click();
    });
})();
