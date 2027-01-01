// Uses a real illustrated book to check the footer and text across page turns.
const assert = require('assert/strict');
const {createHash} = require('crypto');
const fs = require('fs-extra');
const os = require('os');
const path = require('path');
const {spawn} = require('child_process');
const {pipeline} = require('stream/promises');
const {ZipFile} = require('yazl');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const {createFixture, unusedPort} = require('./binary-smoke-test');
const readerPassword = 'local-smoke-fixture';
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));
const textHash = text => createHash('sha256').update(text.replace(/\s+/g, ' ').trim()).digest('hex');

async function checkReaderTextAnchors(browser) {
    const page = await browser.newPage();
    try {
        const origin = 'http://reader.test';
        const readerDir = path.resolve(__dirname, '../client/components/Reader');
        await page.route(origin + '/', route => route.fulfill({contentType: 'text/html', body: '<main></main>'}));
        for (const name of ['readerHighlightsUtils', 'readerTextUtils']) {
            await page.route(origin + '/' + name, route => route.fulfill({
                contentType: 'text/javascript', path: path.join(readerDir, name + '.js'),
            }));
        }
        await page.goto(origin);
        const results = await page.evaluate(async() => {
            const {applyHighlightsToHtml, extractHighlightPlainText, measureSelectionInRoot} = await import('/readerHighlightsUtils');
            const root = document.querySelector('main');
            root.innerHTML = '<p>İstanbul, İzmir, İpek. Son cümle.</p><p>First line<br><em>Second</em> line.</p>';
            const first = root.firstChild.firstChild;
            const second = root.lastChild;
            const result = [];
            for (const [from, start, to, end] of [
                [first, first.textContent.indexOf('Son'), first, first.textContent.length],
                [second.firstChild, 6, second.querySelector('em').firstChild, 6],
            ]) {
                const range = document.createRange();
                range.setStart(from, start);
                range.setEnd(to, end);
                const selection = getSelection();
                selection.removeAllRanges();
                selection.addRange(range);
                const bookmark = {id: 'selection', color: 'blue', excerpt: selection.toString(), ...measureSelectionInRoot(root, range)};
                const documentLineBreaks = new Set();
                const documentText = extractHighlightPlainText(root.innerHTML, documentLineBreaks);
                for (const paged of [false, true]) {
                    const rendered = document.createElement('div');
                    rendered.innerHTML = applyHighlightsToHtml(root.innerHTML, [bookmark], {paged, documentText, documentLineBreaks});
                    result.push(Array.from(rendered.querySelectorAll('mark'), mark => mark.textContent));
                }
            }
            return result;
        });
        assert.deepEqual(results, [['Son cümle.'], ['Son cümle.'], ['line', 'Second'], ['line', 'Second']]);
        const scroll = await page.evaluate(async() => {
            const {visibleScrollSnippet,findReaderTextPositionByDocumentSnippet:find} = await import('/readerTextUtils');
            const scroller = document.querySelector('main');
            scroller.style.cssText = 'width:600px;height:120px;overflow:auto;font:20px/30px Arial';
            scroller.innerHTML = '<article><img style="float:left;width:60px;height:55px">' +
                '<blockquote style="margin:0 80px;text-indent:24px"></blockquote></article>';
            const root = scroller.firstChild, quote = root.lastChild;
            const samples = [];
            for (const length of [11,12,23,24]) {
                quote.textContent = 'abcdefghijklmnopqrstuvwx'.slice(0,length);
                const snippet = visibleScrollSnippet(scroller,root);
                const match = find(root,snippet,true);
                samples.push([snippet.length,match?.node === quote.firstChild && match.offset === 0]);
            }
            const short = quote.textContent.slice(0,12);
            const strict = find(root,short);
            const missing = find(root,short + ' never appeared in the book',true);
            root.append(quote.cloneNode(true));
            const duplicate = find(root,short,true);
            root.replaceChildren(document.createElement('img'),quote);
            root.firstChild.style.cssText = 'display:block;height:100px;width:100%';
            return {samples,strict,missing,duplicate,gap:visibleScrollSnippet(scroller,root)};
        });
        assert.deepEqual(scroll, {samples:[[0,false],[12,true],[23,true],[24,true]],
            strict:null,missing:null,duplicate:null,gap:''});
    } finally {await page.close();}
}

function readRenderedPage(page) {
    return page.evaluate(async() => {
        const html = document.querySelector('.reader-page-sheet--live .reader-html');
        const images = Array.from(html.querySelectorAll('img'));
        await Promise.allSettled(images.map(img => img.decode()));
        const bounds = html.getBoundingClientRect();
        const clip = Math.min(bounds.bottom, document.querySelector('.reader-scroll').getBoundingClientRect().bottom);
        const walker = document.createTreeWalker(html, NodeFilter.SHOW_TEXT);
        const range = document.createRange();
        let textBottom = bounds.top;
        while (walker.nextNode()) {
            if (!walker.currentNode.textContent.trim()) continue;
            range.selectNodeContents(walker.currentNode);
            for (const rect of range.getClientRects()) textBottom = Math.max(textBottom, rect.bottom);
        }
        return {height: bounds.height, freeBottom: clip - textBottom, lineHeight: parseFloat(getComputedStyle(html).lineHeight),
            images: images.filter(img => img.naturalHeight === 1000).length,
            paragraphs: Array.from(html.querySelectorAll('.reader-paragraph'), p => p.textContent)};
    });
}

async function stubReaderState(page, preferences, progress = {}, {onSave, bookmarks = []} = {}) {
    await page.routeWebSocket('**/ws', socket => {
        const server = socket.connectToServer();
        server.onMessage(message => socket.send(message));
        socket.onMessage(message => {
            const request = JSON.parse(message);
            if (onSave && request.action === 'update-reader-progress') {
                onSave(request.progress, request.bookUid);
                socket.send(JSON.stringify({requestId: request.requestId, _rok: 1}));
                socket.send(JSON.stringify({requestId: request.requestId, progress: request.progress}));
                return;
            }
            if (request.action !== 'get-reader-state') return server.send(message);
            socket.send(JSON.stringify({requestId: request.requestId, _rok: 1}));
            socket.send(JSON.stringify({requestId: request.requestId, preferences, progress, bookmarks}));
        });
    });
}

async function checkQuoteDownloads(browser, url) {
    const page = await browser.newPage({serviceWorkers: 'block'});
    try {
        const bookmarks = [
            {id: 'plain', title: 'Закладка без выделения', percent: .1},
            {id: 'quote', title: 'Глава 2', percent: .2, color: 'blue',
                excerpt: 'Читатель открывает книгу', note: 'Моя заметка', createdAt: '2026-03-01T10:00:00Z'},
        ];
        await stubReaderState(page, {readMode: 'scroll'}, {}, {bookmarks});
        await page.goto(url);
        await page.locator('.reader-book-progress.is-clickable').click();
        for (const ext of ['csv', 'md', 'txt']) {
            await page.getByTestId('reader-quote-export').click();
            const [file] = await Promise.all([
                page.waitForEvent('download'),
                page.getByTestId(`quote-export-${ext}`).click(),
            ]);
            assert.equal(path.extname(file.suggestedFilename()), '.' + ext);
            const text = await fs.readFile(await file.path(), 'utf8');
            assert.match(text, /Packaged smoke book/);
            assert.match(text, /Читатель открывает книгу/);
            assert.match(text, /Моя заметка/);
            assert.doesNotMatch(text, /Закладка без выделения/);
            if (ext === 'csv') assert.equal(text.trim().split(/\r?\n/).length, 2, 'CSV header and one quote');
            if (ext === 'md') assert.match(text, /^> Читатель открывает книгу/m);
        }
        console.log('ok quote downloads from My Places in CSV, Markdown and TXT');
    } finally {await page.close();}
}

async function checkPagedIllustrations(browser, url, theme, viewport, slowImage = '') {
    const context = await browser.newContext({viewport, serviceWorkers: 'block'});
    try {
        const page = await context.newPage();
        if (slowImage) await page.addInitScript(source => {
            // Delay metadata lookup without delaying the actual image in the visible page.
            const NativeImage = window.Image;
            const src = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'src');
            const complete = Object.getOwnPropertyDescriptor(HTMLImageElement.prototype, 'complete');
            window.Image = function(...args) {
                const image = new NativeImage(...args);
                let pending = false;
                Object.defineProperty(image, 'src', {
                    get: () => src.get.call(image),
                    set(value) {
                        if (value.endsWith(source)) pending = true;
                        else src.set.call(image, value);
                    },
                });
                Object.defineProperty(image, 'complete', {get: () => !pending && complete.get.call(image)});
                return image;
            };
        }, slowImage);
        const settings = {readMode: 'paged', pageAnimation: 'none'};
        await stubReaderState(page, {theme, ...settings, einkProfile: settings});
        await page.goto(url);
        await page.locator(`.reader-theme-${theme} .reader-page-sheet--live`).first().waitFor();
        await page.waitForFunction(() => /pagination: (done|cached)/.test(document.querySelector('.reader-debug-panel')?.textContent)
            && !document.querySelector('.reader-reflow-indicator--strong'));
        const sheet = page.locator('.reader-page-sheet--live');
        const total = await page.locator('.reader-debug-panel').evaluate(node => Number(/page:\s*\d+\/(\d+)/.exec(node.textContent)?.[1]));
        assert(Number.isInteger(total) && total > 1);
        const images = [];
        for (let index = 0; index < total; index++) {
            await page.waitForFunction(target => document.querySelector('.reader-page-sheet--live')?.dataset.pageIndex === String(target), index);
            images.push(...await sheet.evaluate(async(element, index) => {
                const clip = element.querySelector('.reader-html').getBoundingClientRect();
                const scroll = element.closest('.reader-scroll').getBoundingClientRect();
                const figures = Array.from(element.querySelectorAll('.reader-image-block img'));
                await Promise.all(figures.map(image => image.decode()));
                return figures.map(image => {
                    const rect = image.getBoundingClientRect();
                    return {page:index+1, height:rect.height, pending:image.hasAttribute('data-reader-image-pending'),
                        offset:rect.top-clip.top, available:clip.height,
                        text:element.innerText.trim().slice(0, 100),
                        hidden: Math.max(0, Math.max(clip.top, scroll.top) - rect.top, rect.bottom - Math.min(clip.bottom, scroll.bottom))};
                });
            }, index));
            if (slowImage) assert((await readRenderedPage(page)).freeBottom >= -1,
                `Text alongside an illustration with late dimensions is clipped on page ${index + 1}`);
            if (index < total - 1) await page.keyboard.press('PageDown');
        }
        assert.equal(images.length, 2, `${theme} ${viewport.width}px shows both illustrations`);
        assert(images.every(image => image.height > 0 && image.hidden <= 1),
            `${theme} ${viewport.width}px clips illustrations: ${JSON.stringify(images)}`);
        if (slowImage) assert(images.every(image => image.pending), 'The viewport test must use the reserved image size');
        if (theme === 'eink' && viewport.width === 980) {
            const cachedImages = await page.evaluate(() => new Promise((resolve, reject) => {
                const open = indexedDB.open('inpx.reader.pages');
                open.onerror = () => reject(open.error);
                open.onsuccess = () => {
                    const db = open.result;
                    const request = db.transaction('layouts').objectStore('layouts').getAll();
                    request.onerror = () => {db.close(); reject(request.error);};
                    request.onsuccess = () => {
                        db.close();
                        resolve(request.result.map(layout => layout.pages.flatMap(page =>
                            Array.from(page.html.matchAll(/<img\b[^>]+>/g), match => match[0])
                                .filter(tag => tag.includes('class="reader-inline-image"')))));
                    };
                };
            }));
            assert(cachedImages.some(images => images.length === 2 && images.every(tag =>
                /data-reader-image="\d+"/.test(tag) && !/\ssrc=/.test(tag))),
            'The cached layout keeps both illustration references without embedding the image binaries');
        }
    } finally {await context.close();}
}

async function checkPagedOpening(browser, url, progress, compact) {
    const context = await browser.newContext({
        viewport: compact ? {width: 390, height: 844} : {width: 1440, height: 900},
        isMobile: compact, hasTouch: compact, serviceWorkers: 'block',
    });
    try {
        const page = await context.newPage();
        await stubReaderState(page, {readMode: 'paged'}, progress);
        await page.addInitScript(saved => {
            const sample = () => {
                const debug = document.querySelector('.reader-debug-panel')?.textContent || '';
                const live = document.querySelector('.reader-page-sheet--live');
                const total = Number(/page:\s*\d+\/(\d+)/.exec(debug)?.[1]);
                const overlay = document.querySelector('.reader-reflow-indicator--strong:not(.reader-reflow-fade-leave-active)');
                if (live && !overlay && /pagination: (building|cached)/.test(debug) && total >= 1) {
                    window.__opening = {index: Number(live.dataset.pageIndex), text: live.innerText};
                    if (!saved) window.dispatchEvent(new KeyboardEvent('keydown', {key: 'PageDown', cancelable: true}));
                    return;
                }
                requestAnimationFrame(sample);
            };
            requestAnimationFrame(sample);
        }, !!progress.textSnippet);
        await page.goto(url);
        await page.waitForFunction(() => /pagination: done/.test(document.querySelector('.reader-debug-panel')?.textContent)
            && !document.querySelector('.reader-reflow-indicator--strong')
            && document.querySelectorAll('.reader-page-sheet--live').length === 1);
        const opening = await page.evaluate(() => window.__opening);
        assert(opening, 'The book must be readable while subsequent pages are still building');
        const index = Number(await page.locator('.reader-page-sheet--live').getAttribute('data-page-index'));
        if (progress.textSnippet) {
            assert(opening.text.includes(progress.textSnippet), 'Restore the saved text before revealing the book');
            assert.equal(index, opening.index);
            await page.reload();
            await page.waitForFunction(() => /pagination: cached/.test(document.querySelector('.reader-debug-panel')?.textContent)
                && !document.querySelector('.reader-reflow-indicator--strong')
                && document.querySelectorAll('.reader-page-sheet--live').length === 1 && window.__opening);
            assert.equal(await page.evaluate(() => window.__opening.index), index, 'First visible cached page matches the saved text');
            const restored = page.locator('.reader-page-sheet--live');
            assert.equal(Number(await restored.getAttribute('data-page-index')), index);
            assert((await restored.innerText()).includes(progress.textSnippet), 'Reload restores the saved text from persisted pages');
        } else {
            assert.equal(opening.index, 0);
            assert.equal(index, 1, 'Finishing pagination must preserve an early page turn');
        }
    } finally {await context.close();}
}

async function checkOpeningWithClippedViewport(browser, url) {
    const context = await browser.newContext({viewport: {width: 390, height: 844}, isMobile: true, hasTouch: true, serviceWorkers: 'block'});
    try {
        const page = await context.newPage();
        await stubReaderState(page, {readMode: 'paged'});
        await page.addInitScript(() => {
            // Two layout viewport heights leave the same usable area for the page.
            Object.defineProperty(window.visualViewport, 'height', {configurable: true, get: () => 440});
            const observer = new MutationObserver(() => {
                if (!document.head) return;
                observer.disconnect();
                const style = document.createElement('style');
                const height = sessionStorage.getItem('smallerLayoutViewport') ? 520 : 650;
                style.textContent = `.reader-scroll {max-height: ${height}px}`;
                document.head.appendChild(style);
            });
            observer.observe(document, {childList: true, subtree: true});
        });
        await page.goto(url);
        await page.waitForFunction(() => /pagination: done/.test(document.querySelector('.reader-debug-panel')?.textContent)
            && !document.querySelector('.reader-reflow-indicator--strong')
            && document.querySelector('.reader-page-sheet--live'), undefined, {timeout: 15000});
        const geometry = () => page.evaluate(() => ({
            scrollerHeight: document.querySelector('.reader-scroll').clientHeight,
            pageHeight: document.querySelector('.reader-page-sheet--live').clientHeight,
        }));
        const first = await geometry();
        await page.evaluate(() => sessionStorage.setItem('smallerLayoutViewport', 'true'));
        await page.reload();
        await page.waitForFunction(() => /pagination: (done|cached)/.test(document.querySelector('.reader-debug-panel')?.textContent)
            && !document.querySelector('.reader-reflow-indicator--strong')
            && document.querySelector('.reader-page-sheet--live'), undefined, {timeout: 15000});
        const reopened = await geometry();
        assert.notEqual(reopened.scrollerHeight, first.scrollerHeight);
        assert.equal(reopened.pageHeight, first.pageHeight);
        assert.match(await page.locator('.reader-debug-panel').textContent(), /pagination: cached/,
            'Reopening with the same usable page area must reuse the saved pagination');

        await page.evaluate(() => {
            Object.defineProperty(window.visualViewport, 'height', {get: () => 380});
            window.visualViewport.dispatchEvent(new Event('resize'));
        });
        await page.waitForFunction(previousHeight => {
            const sheet = document.querySelector('.reader-page-sheet--live');
            return !!sheet && sheet.clientHeight < previousHeight && getComputedStyle(sheet).visibility === 'visible'
                && /pagination: done/.test(document.querySelector('.reader-debug-panel')?.textContent);
        }, reopened.pageHeight, {timeout: 15000});
        assert.equal((await geometry()).scrollerHeight, reopened.scrollerHeight,
            'Changing the visual viewport alone must reflow the page');
    } finally {await context.close();}
}

async function checkMobileViewportTransitions(browser, url) {
    const portrait = {width: 390, height: 844};
    const context = await browser.newContext({viewport: portrait, isMobile: true, hasTouch: true, serviceWorkers: 'block'});
    try {
        const page = await context.newPage();
        await stubReaderState(page, {readMode: 'paged', contentWidthMode: 'viewport', pageAnimation: 'none'});
        const waitForSheet = (width, maximumHeight, minimumHeight = 0) => page.waitForFunction(({width, maximumHeight, minimumHeight}) => {
            const sheets = document.querySelectorAll('.reader-page-sheet--live');
            const sheet = sheets[0];
            return innerWidth === width && sheets.length === 1 && sheet.offsetWidth >= width - 40
                && sheet.offsetHeight > minimumHeight && sheet.offsetHeight < maximumHeight
                && getComputedStyle(sheet).visibility === 'visible' && !document.querySelector('.reader-reflow-indicator--strong');
        }, {width, maximumHeight, minimumHeight});
        await page.goto(url);
        await waitForSheet(portrait.width, portrait.height);
        await page.keyboard.press('PageDown');
        await page.waitForFunction(() => document.querySelector('.reader-page-sheet--live')?.dataset.pageIndex === '1');
        const earlyRotation = await page.evaluate(async() => {
            const sheet = document.querySelector('.reader-page-sheet--live');
            if ('onorientationchange' in window) window.dispatchEvent(new Event('orientationchange'));
            else screen.orientation.dispatchEvent(new Event('change'));
            await Promise.resolve();
            return {viewport: innerWidth, hidden: getComputedStyle(sheet).visibility === 'hidden',
                waiting: !!document.querySelector('.reader-page-sheet--placeholder')};
        });
        assert.deepEqual(earlyRotation, {viewport: portrait.width, hidden: true, waiting: true},
            'An orientation event hides the old sheet before the viewport changes');

        // A turn of 180 degrees can leave the viewport the same size.
        await waitForSheet(portrait.width, portrait.height);
        assert.equal(await page.locator('.reader-page-sheet--live').getAttribute('data-page-index'), '1');

        const landscape = {width: 844, height: 390};
        await page.setViewportSize(landscape);
        await waitForSheet(landscape.width, landscape.height);
        await page.setViewportSize(portrait);
        await waitForSheet(portrait.width, portrait.height, landscape.height);

        const heightBeforeResize = await page.locator('.reader-page-sheet--live').evaluate(sheet => sheet.offsetHeight);
        const observedResize = await page.evaluate(() => new Promise(resolve => {
            const scroller = document.querySelector('.reader-scroll');
            const height = scroller.clientHeight - 160;
            const observer = new ResizeObserver(() => {
                if (scroller.clientHeight !== height) return;
                observer.disconnect();
                queueMicrotask(() => {
                    const sheet = document.querySelector('.reader-page-sheet--live');
                    resolve({hidden: getComputedStyle(sheet).visibility === 'hidden', waiting: !!document.querySelector('.reader-page-sheet--placeholder')});
                });
            });
            observer.observe(scroller);
            scroller.style.maxHeight = `${height}px`;
        }));
        assert.deepEqual(observedResize, {hidden: true, waiting: true}, 'A container resize hides the clipped sheet before the next animation frame');
        await waitForSheet(portrait.width, heightBeforeResize);
    } finally {await context.close();}
}

async function checkOpeningWithWideningViewport(browser, url) {
    const context = await browser.newContext({viewport: {width: 1440, height: 900}, serviceWorkers: 'block'});
    try {
        const page = await context.newPage();
        await stubReaderState(page, {readMode: 'paged', contentWidthMode: 'viewport'});
        await page.addInitScript(() => {
            const state = window.__openingWidths = {};
            const observer = new MutationObserver(() => {
                const scroller = document.querySelector('.reader-scroll--paged');
                if (!scroller) return;
                if (!state.initialScroller) {
                    scroller.style.width = '1040px';
                    state.initialScroller = scroller.clientWidth;
                }
                if (!/pagination: building/.test(document.querySelector('.reader-debug-panel')?.textContent)) return;
                scroller.style.removeProperty('width');
                state.finalScroller = scroller.clientWidth;
                observer.disconnect();
            });
            observer.observe(document, {subtree: true, childList: true, characterData: true});
            const sample = () => {
                const live = document.querySelector('.reader-page-sheet--live');
                if (live && getComputedStyle(live).visibility === 'visible') {
                    state.firstSheet = live.offsetWidth;
                    return;
                }
                requestAnimationFrame(sample);
            };
            requestAnimationFrame(sample);
        });
        await page.goto(url);
        await page.waitForFunction(() => {
            const live = document.querySelector('.reader-page-sheet--live');
            const state = window.__openingWidths;
            return state?.firstSheet && state.finalScroller > state.initialScroller && live?.offsetWidth > state.initialScroller
                && /pagination: done/.test(document.querySelector('.reader-debug-panel')?.textContent);
        }, undefined, {timeout: 20000});
        const widths = await page.evaluate(() => ({...window.__openingWidths,
            finalSheet: document.querySelector('.reader-page-sheet--live').offsetWidth}));
        assert.equal(widths.firstSheet, widths.finalSheet, 'Opening must not show a page measured before the reader widened');
    } finally {await context.close();}
}

async function checkReaderControlKeys(page) {
    const intercepted = await page.evaluate(() => {
        const controls = document.createElement('div');
        controls.id = 'reader-control-test';
        controls.style.cssText = 'position:fixed;top:0;left:0';
        controls.innerHTML = '<button>Test</button><a href="#link">Link</a><span role="slider" tabindex="0"></span>';
        document.body.append(controls);
        const blocked = [];
        for (const control of controls.children) {
            control.focus();
            for (const key of [' ', 'PageUp', 'PageDown']) {
                const event = new KeyboardEvent('keydown', {key, bubbles:true, cancelable:true});
                if (!control.dispatchEvent(event)) blocked.push([control.tagName,key]);
            }
        }
        controls.firstChild.onclick = () => { controls.dataset.activated = 'yes'; };
        controls.firstChild.focus();
        return blocked;
    });
    assert.deepEqual(intercepted, [], 'Reader must leave navigation keys to the focused control');
    await page.keyboard.press('Space');
    const controls = page.locator('#reader-control-test');
    assert.equal(await controls.getAttribute('data-activated'), 'yes', 'Space activates a focused button');
    await controls.evaluate(el=>el.remove());
}

async function checkScrollResume(browser, url) {
    const prefs = {readMode:'scroll', lineHeight:1.45, showStatusBar:false, contentWidthMode:'viewport'};
    const open = async (width, progress, onSave) => {
        const page = await browser.newPage({viewport:{width,height:800},serviceWorkers:'block'});
        await stubReaderState(page, prefs, progress, {onSave});
        if (onSave) {
            await page.goto(new URL('/#/profile', url).href);
            await page.getByRole('region', {name:'Текущий профиль'}).getByRole('button', {name:'Войти', exact:true}).click();
            await page.getByRole('textbox', {name:'Логин', exact:true}).fill('admin');
            await page.getByRole('textbox', {name:'Пароль', exact:true}).fill(readerPassword);
            await page.getByRole('button', {name:'OK', exact:true}).click();
            await page.locator('.profile-bottom .profile-logout').waitFor();
        }
        await page.goto(url);
        await page.locator('.reader-scroll .reader-paragraph').first().waitFor({state:'visible'});
        await page.evaluate(() => document.fonts.ready.then(() => true));
        await page.waitForFunction(() => !document.querySelector('.reader-reflow-indicator--strong'));
        return page;
    };
    const location = page => page.locator('.reader-scroll').evaluate(el => {
        const target = Array.from(el.querySelectorAll('.reader-paragraph')).find(p=>p.textContent.startsWith('Абзац 6.7.'));
        const line = parseFloat(getComputedStyle(target).lineHeight);
        return {top:el.scrollTop, height:el.clientHeight,
            offset:target.getBoundingClientRect().top-el.getBoundingClientRect().top, line};
    });
    let saved;
    const page = await open(1280, {}, (progress, uid)=>{
        assert.equal(uid, new URLSearchParams(new URL(url).hash.split('?')[1]).get('bookUid'));
        saved = progress;
    });
    let top;
    try {
        await checkReaderControlKeys(page);
        await page.keyboard.press('Escape');
        await page.locator('.reader-page--immersive').waitFor();
        assert.equal(await page.locator('.reader-status-bar:visible').count(),0);
        const {height,line} = await location(page);
        const step = Math.round(height - 2*line);
        for (const [key,expected] of [['Space',step],['Shift+Space',0],['PageDown',step],['PageUp',0]]) {
            await page.keyboard.press(key);
            await page.waitForFunction(y=>Math.abs(document.querySelector('.reader-scroll').scrollTop-y)<=1,expected,{timeout:3000});
        }
        await page.keyboard.press('Escape');
        await page.locator('.reader-page--immersive').waitFor({state:'detached'});
        const pos = await location(page);
        await page.locator('.reader-scroll').evaluate((el,y)=>new Promise(resolve=>{
            el.scrollTop=y;
            requestAnimationFrame(()=>requestAnimationFrame(()=>resolve()));
        }),pos.top+pos.offset);
        top = (await location(page)).top;
        // Navigate before the 800 ms save timer. The request must still identify this book.
        await page.evaluate(()=>{location.hash='#/reader';});
        await page.locator('.reader-scroll .reader-paragraph').first().waitFor({state:'detached'});
        assert(saved?.sectionId && saved.percent > 0 && saved.textSnippet?.startsWith('Абзац 6.7.'), JSON.stringify(saved));
    } finally { await page.close(); }

    // Fresh contexts have no local progress. Only the server payload can restore the book.
    const repeated = 'Читатель открывает книгу и возвращается к сохранённой странице.';
    for (const [width,progress] of [[1280,{...saved,textSnippet:''}], [1280,{...saved,textSnippet:repeated}], [1280,saved], [920,saved]]) {
        const reopened = await open(width, progress);
        try {
            const state = await location(reopened);
            if (width === 1280) assert(Math.abs(state.top-top)<=2, JSON.stringify({top,state}));
            else assert(Math.abs(state.offset)<=state.line, JSON.stringify(state));
        } finally { await reopened.close(); }
    }
    console.log('ok scroll keyboard overlap, save before leaving, chapter progress and text after reflow');
}

async function checkScrollOpening(browser, url) {
    const scenarios = [
        {widthMode: 'viewport', progress: {}},
        {widthMode: 'fixed', progress: {percent: .25, updatedAt: new Date().toISOString()}},
        {widthMode: 'viewport', progress: {percent: .996, updatedAt: new Date().toISOString()}},
    ];
    for (const {widthMode, progress} of scenarios) {
        const context = await browser.newContext({viewport: {width: 1440, height: 900}, serviceWorkers: 'block'});
        try {
            const page = await context.newPage();
            await stubReaderState(page, {readMode: 'scroll', contentWidthMode: widthMode, contentWidth: 680}, progress);
            await page.addInitScript(() => {
                window.__scrollOpening = () => {
                    const body = document.querySelector('.reader-body:not(.reader-body--paged)');
                    const scroller = document.querySelector('.reader-scroll');
                    if (!body?.querySelector('.reader-paragraph') || getComputedStyle(body).visibility !== 'visible') return null;
                    return {width: body.offsetWidth, top: scroller.scrollTop};
                };
                const sample = () => {
                    window.__firstScrollFrame = window.__scrollOpening();
                    if (!window.__firstScrollFrame) requestAnimationFrame(sample);
                };
                requestAnimationFrame(sample);
            });
            await page.goto(url);
            await page.waitForFunction(() => window.__firstScrollFrame && !document.querySelector('.reader-reflow-indicator--strong'));
            const {first, settled} = await page.evaluate(() => ({first: window.__firstScrollFrame, settled: window.__scrollOpening()}));
            assert.equal(first.width, settled.width, `The first frame keeps the ${widthMode} width`);
            if (widthMode === 'fixed') assert.equal(first.width, 680);
            if (progress.percent) {
                assert(settled.top > 0, 'The saved scroll position is restored');
                assert.equal(first.top, settled.top, 'The first frame already shows the saved scroll position');
            }
            if (progress.percent === .996) {
                const status = await page.locator('.reader-desktop-footer .reader-status-main').innerText();
                assert.match(status, /99%/, 'An unfinished book must not be rounded up to 100%');
            }
        } finally {await context.close();}
    }
}

(async() => {
    const directory = process.env.INPX_ARTIFACT_DIR || await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-reader-footer-'));
    await fs.ensureDir(directory);
    let browser, child, page, output = '';
    try {
        const library = path.join(directory, 'library'), data = path.join(directory, 'data');
        await createFixture(library);
        const zip = new ZipFile();
        const archive = pipeline(zip.outputStream, fs.createWriteStream(path.join(library, 'smoke.zip')));
        const paragraph = 'Читатель открывает книгу и возвращается к сохранённой странице. Нижняя панель показывает номер страницы, главу и прогресс. ';
        const image = 'iVBORw0KGgoAAAANSUhEUgAAACAAAAPoAQAAAACXUsEdAAAAI0lEQVR42u3EMQEAMAzAoHT+Pbcq9sHBbPWSJEmSJEmS9LED19IIz3kFiwoAAAAASUVORK5CYII=';
        const sourceParagraphs = [];
        const sections = Array.from({length: 8}, (_, chapter) => {
            const illustrated = chapter === 2 || chapter === 3;
            const paragraphs = Array.from({length: 14}, (_, row) => {
                const text = `Абзац ${chapter + 1}.${row + 1}. ${paragraph.repeat(illustrated ? 1 : 8)}Конец ${chapter + 1}.${row + 1}.`;
                sourceParagraphs.push(text);
                return `<p>${text}</p>`;
            });
            const figure = illustrated ? '<image l:href="#tall"/>' : '';
            return `<section><title><p>Глава ${chapter + 1}. Заголовок проверочной главы</p></title>${figure}${paragraphs.join('')}</section>`;
        });
        zip.addBuffer(Buffer.from(`<FictionBook xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><book-title>Packaged smoke book</book-title></title-info></description><body>${sections.join('')}</body><binary id="tall" content-type="image/png">${image}</binary></FictionBook>`), '1.fb2');
        zip.end(); await archive;
        await fs.copy(path.resolve(process.env.INPX_READER_PUBLIC_DIR || path.join(require('../build/dist-dir'), 'tmp/public')), path.join(data, 'public'));
        const port = await unusedPort(), base = `http://127.0.0.1:${port}`;
        child = spawn(process.execPath, [path.resolve('server'), `--data-dir=${data}`, `--config=${library}/config.json`, `--lib-dir=${library}`, `--port=${port}`, '--host=127.0.0.1'], {
            windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'], env: {...process.env, INPX_LIBRARY_SOURCES: '', LIBRARY_SOURCES: '',
                INPX_REQUIRE_AUTH: 'false', INPX_AUTH_MODE: 'local', INPX_ALLOW_ANONYMOUS_ACCESS: 'true', INPX_ADMIN_PASSWORD:readerPassword,
                INPX_TTS_ENABLED: 'false', INPX_TELEGRAM_BOT_ENABLED: 'false'},
        });
        for (const stream of [child.stdout, child.stderr]) stream.on('data', part => {output = (output + part).slice(-6000);});
        let ready = false;
        for (let i = 0; i < 120; i++) {
            try {const r = await fetch(base + '/ready'); ready = r.ok && (await r.json()).ready;} catch { /* Server is starting. */ }
            if (ready || child.exitCode !== null) break;
            await pause(500);
        }
        assert(ready, output);
        const catalog = await (await fetch(base + '/ebook?q=Packaged')).text();
        const encoded = catalog.match(/[?&](?:amp;)?uid=([^"&]+)/)?.[1];
        assert(encoded, 'Fixture book found in the catalog');
        browser = await chromium.launch({headless: true, executablePath: process.env.INPX_CHROMIUM_PATH || undefined});
        await checkReaderTextAnchors(browser);
        const illustratedUrl = `${base}/#/reader?bookUid=${encoded}&debugReader=1`;
        await checkQuoteDownloads(browser, illustratedUrl);
        await checkScrollResume(browser, illustratedUrl);
        await checkPagedIllustrations(browser, illustratedUrl, 'eink', {width: 980, height: 740});
        await checkPagedIllustrations(browser, illustratedUrl, 'eink', {width: 390, height: 620});
        await checkPagedIllustrations(browser, illustratedUrl, 'dark', {width: 980, height: 740});
        await checkPagedIllustrations(browser, illustratedUrl, 'eink', {width: 980, height: 740}, image);
        const context = await browser.newContext({viewport: {width: 1440, height: 900}, serviceWorkers: 'block'});
        page = await context.newPage();
        page.setDefaultTimeout(30000);
        const errors = [];
        page.on('pageerror', error => errors.push(error.message));
        await page.addInitScript(() => {
            const samples = window.__readerFooterSamples = [];
            const phases = window.__readerBuildPhases = [];
            window.__readFooter = () => {
                const bar = document.querySelector('.reader-desktop-footer .reader-status-bar');
                if (!bar) return null;
                const rect = bar.getBoundingClientRect();
                const text = bar.querySelector('.reader-status-main').textContent.trim();
                const counter = /\|\s*(\d+)\/(\d+)/.exec(text);
                return {text, page: Number(counter?.[1]), total: Number(counter?.[2]), width: rect.width, height: rect.height,
                    busy: !!bar.querySelector('.reader-status-bar-spinner'), visiblePage: !!document.querySelector('.reader-page-sheet--live')};
            };
            const sample = () => {
                const state = window.__readFooter();
                if (state && samples.length < 200 && JSON.stringify(state) !== JSON.stringify(samples.at(-1))) samples.push(state);
                const debug = document.querySelector('.reader-debug-panel');
                const phase = /pagination: (\w+)/.exec(debug?.textContent || '')?.[1];
                if (phase && phase !== phases.at(-1)) phases.push(phase);
                requestAnimationFrame(sample);
            };
            requestAnimationFrame(sample);
        });
        await page.goto(`${base}/#/reader?bookUid=${encoded}&debugReader=1`);
        await page.locator('.reader-body .reader-html').getByText(/Абзац 1\.1/).first().waitFor();
        const settings = page.locator('.reader-toolbar-quick-actions button:has(.la-sliders-h)');
        const options = page.locator('.reader-toolbar-actions');
        await settings.click();
        await options.getByRole('button', {name: 'Статус', exact: true}).click();
        for (const name of ['Часы', 'Шкала прогресса', 'Осталось страниц'])
            await options.getByRole('button', {name, exact: true}).click();
        await options.getByRole('button', {name: 'Страница', exact: true}).click();
        await options.getByRole('button', {name: 'Страницы', exact: true}).click();
        await options.getByRole('button', {name: 'Без анимации', exact: true}).click();
        await settings.click();
        await page.waitForFunction(() => {
            const state = window.__readFooter();
            return state?.visiblePage && state.total > 2 && !document.querySelector('.reader-reflow-indicator,.reader-loading');
        });
        await page.waitForFunction(() => window.__readerFooterSamples.some(state => state.busy && !state.visiblePage));
        // The toolbar button keeps focus after the settings panel closes.
        await settings.focus();
        await page.keyboard.press('PageDown');
        assert.equal(await page.evaluate(() => window.__readFooter().page), 1);
        await settings.blur();
        await page.keyboard.press('PageDown');
        await page.waitForFunction(() => {const state = window.__readFooter(); return state?.page === 2 && !state.text.startsWith('Прочитано 0%');});
        const before = await page.evaluate(() => {window.__readerFooterSamples.length = 0; return window.__readFooter();});
        await page.locator('.reader-desktop-footer').screenshot({path: path.join(directory, 'reader-footer-before.png')});
        await page.setViewportSize({width: 1440, height: 740});
        const pendingTurn = await page.waitForFunction(() => {
            if (!document.querySelector('.reader-page-stage--waiting .reader-page-sheet--placeholder')) return null;
            const sheet = document.querySelector('.reader-page-sheet--live');
            const result = {index: sheet.dataset.pageIndex, hidden: getComputedStyle(sheet).visibility === 'hidden'};
            window.dispatchEvent(new KeyboardEvent('keydown', {key: 'PageDown', cancelable: true}));
            queueMicrotask(() => {result.next = document.querySelector('.reader-page-sheet--live').dataset.pageIndex;});
            return result;
        });
        const {hidden, index, next} = await pendingTurn.jsonValue();
        assert(hidden, 'A page built for a taller viewport is hidden while the smaller layout is prepared');
        assert.equal(next, index, 'PageDown cannot skip text while the old page is clipped');
        await page.waitForFunction(total => {
            const state = window.__readFooter(); return state?.total > total && state.visiblePage;
        }, before.total);
        await pause(400);
        const samples = await page.evaluate(() => window.__readerFooterSamples.slice());
        const after = await page.evaluate(() => window.__readFooter());
        await page.locator('.reader-desktop-footer').screenshot({path: path.join(directory, 'reader-footer-after.png')});
        assert(!samples.some(state => state.visiblePage && state.busy), 'A background rebuild must not replace the visible page status: ' + JSON.stringify(samples.slice(0, 8)));
        assert(samples.filter(state => state.total === before.total).every(state => state.text === before.text && Math.abs(state.width - before.width) <= 1 && Math.abs(state.height - before.height) <= 1),
            'The previous page number and footer dimensions stay stable until the new pagination commits');
        assert(after.page >= 2 && after.total > before.total, 'Viewport repagination preserves the reading position');

        const waitForPage = index => page.waitForFunction(index =>
            document.querySelector('.reader-page-sheet--live')?.dataset.pageIndex === String(index), index);
        const readingPage = Math.floor(after.total / 2);
        for (let index = after.page; index < readingPage; index++) {
            await page.keyboard.press('PageDown');
            await waitForPage(index);
        }
        const regular = await readRenderedPage(page);
        const regularTotal = after.total;
        const assertReadingPosition = async label => {
            await page.waitForFunction(total => {
                const counter = document.querySelector('.reader-debug-panel')?.textContent.match(/page: \d+\/(\d+)/);
                return Number(counter?.[1]) === total && !document.querySelector('.reader-page-sheet--placeholder')
                    && document.querySelectorAll('.reader-page-sheet--live').length === 1;
            }, regularTotal);
            const visiblePage = Number(await page.locator('.reader-page-sheet--live').getAttribute('data-page-index')) + 1;
            assert.equal(visiblePage, readingPage, label);
            assert.equal(textHash((await readRenderedPage(page)).paragraphs.join(' ')), textHash(regular.paragraphs.join(' ')), label);
        };
        const clickCenter = async() => {
            const bounds = await page.locator('.reader-scroll').boundingBox();
            await page.mouse.click(bounds.x + bounds.width / 2, bounds.y + bounds.height / 2);
        };
        await clickCenter();
        await page.waitForFunction(total => document.querySelector('.reader-page--immersive') && window.__readFooter()?.total < total, after.total);
        const immersive = await readRenderedPage(page);
        assert(immersive.height > regular.height, 'Hiding the toolbar gives the page more usable height');
        assert(immersive.freeBottom >= -1, 'Text fits the taller page after hiding the toolbar');
        assert(immersive.freeBottom < 2 * immersive.lineHeight, 'The taller page uses the extra space for text');
        await clickCenter();
        await page.waitForFunction(total => !document.querySelector('.reader-page--immersive') && window.__readFooter()?.total === total, after.total);
        await assertReadingPosition('Showing the reader toolbar again restores the original text');

        const fullscreen = page.locator('.reader-toolbar-quick-actions button:has(.la-expand-arrows-alt)');
        const viewport = await context.newCDPSession(page);
        const phaseOffset = await page.evaluate(() => window.__readerBuildPhases.length);
        await fullscreen.click();
        await page.waitForFunction(() => !!document.fullscreenElement);
        // Chromium does not allow resizing the browser window while fullscreen.
        await viewport.send('Emulation.setDeviceMetricsOverride', {width: 1440, height: 960, deviceScaleFactor: 1, mobile: false});
        await page.waitForFunction(({total, phaseOffset}) => {
            const phases = window.__readerBuildPhases.slice(phaseOffset);
            return innerHeight === 960 && window.__readFooter()?.total < total
                && phases.includes('building') && phases.at(-1) === 'done';
        }, {total: after.total, phaseOffset});
        const settledPhases = await page.evaluate(() => window.__readerBuildPhases.length);
        await pause(3200);
        const fullscreenPhases = await page.evaluate(offset => window.__readerBuildPhases.slice(offset), phaseOffset);
        assert.equal(fullscreenPhases.length, settledPhases - phaseOffset,
            'Pagination stays idle after fullscreen geometry settles: ' + fullscreenPhases.join(', '));
        await page.locator('.reader-toolbar-quick-actions button:has(.la-compress-arrows-alt)').click();
        await page.waitForFunction(() => !document.fullscreenElement);
        await viewport.send('Emulation.setDeviceMetricsOverride', {width: 1440, height: 740, deviceScaleFactor: 1, mobile: false});
        await page.waitForFunction(total => window.__readFooter()?.total === total, after.total);
        await assertReadingPosition('Exiting fullscreen restores the original text');
        // A pointer click can focus Quasar's inner span instead of the button.
        await page.evaluate(() => document.activeElement.blur());

        const current = await page.evaluate(() => window.__readFooter().page);
        for (let index = current - 1; index > 0; index--) {
            await page.keyboard.press('PageUp');
            await waitForPage(index - 1);
        }
        const displayedParagraphs = [], clippedPages = [];
        let illustrations = 0;
        for (let index = 0; index < after.total; index++) {
            await waitForPage(index);
            const state = await readRenderedPage(page);
            if (state.freeBottom < -1) clippedPages.push({page: index + 1, excess: -state.freeBottom});
            illustrations += state.images;
            displayedParagraphs.push(...state.paragraphs);
            if (index < after.total - 1) await page.keyboard.press('PageDown');
        }
        await fs.writeJson(path.join(directory, 'result.json'), {before, after, samples, fullscreenPhases, clippedPages, errors,
            regular: {height: regular.height, freeBottom: regular.freeBottom}, immersive: {height: immersive.height, freeBottom: immersive.freeBottom}}, {spaces: 2});
        assert.equal(illustrations, 2, 'The fixture must render both tall illustrations');
        assert.deepEqual(clippedPages, [], 'Every text line fits inside the visible page');
        assert.equal(textHash(displayedParagraphs.join(' ')), textHash(sourceParagraphs.join(' ')),
            'Every paragraph survives pagination in source order');

        const horizontalOffset = await page.evaluate(() => window.__readerBuildPhases.length);
        await settings.click();
        await options.getByRole('button', {name: 'Страница', exact: true}).click();
        await options.getByRole('button', {name: 'Горизонтально', exact: true}).click();
        await settings.click();
        await page.waitForFunction(offset => window.__readerBuildPhases.slice(offset).includes('done'), horizontalOffset);
        const horizontalWidths = await page.evaluate(() => {
            const width = selector => document.querySelector(selector).getBoundingClientRect().width;
            return {visible: width('.reader-page-sheet--live .reader-html'), measured: width('.reader-page-sheet--measure .reader-html')};
        });
        assert.equal(horizontalWidths.measured, horizontalWidths.visible,
            'Horizontal pagination measures text at the visible width after subtracting the side margins');
        // Detaching also clears the emulated viewport on Windows Chromium.
        await viewport.detach();
        assert.deepEqual(errors, []);
        const readerUrl = base + '/#/reader?bookUid=' + encoded + '&debugReader=1';
        for (const compact of [false, true]) {
            await checkPagedOpening(browser, readerUrl, {}, compact);
            await checkPagedOpening(browser, readerUrl, {pageIndex: 4, percent: .1, textOffset: -1,
                textSnippet: 'Абзац 2.3. Читатель открывает книгу', updatedAt: new Date().toISOString()}, compact);
        }
        await checkOpeningWithClippedViewport(browser, readerUrl);
        await checkMobileViewportTransitions(browser, readerUrl);
        await checkOpeningWithWideningViewport(browser, readerUrl);
        await checkScrollOpening(browser, readerUrl);
        console.log(`Reader: stable footer (${before.total} → ${after.total} pages) and complete visible text across all ${after.total} pages.`);
    } catch (error) {
        if (page) await page.screenshot({path: path.join(directory, 'failure.png')}).catch(() => {});
        throw error;
    } finally {
        if (browser) await browser.close();
        if (child) child.kill();
    }
})().catch(error => {console.error(error); process.exitCode = 1;});
