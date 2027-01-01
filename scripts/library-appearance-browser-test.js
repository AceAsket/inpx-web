// Optional end-to-end check against an isolated, real library. No user server is modified.
const assert = require('assert/strict');
const fs = require('fs-extra');
const os = require('os');
const path = require('path');
const {spawn} = require('child_process');
const yazl = require('yazl');
const {unusedPort} = require('./binary-smoke-test');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function assertCatalogBottomGap(page) {
    const gap = await page.evaluate(() => {
        const bottom = Math.max(...Array.from(document.querySelectorAll('.library-result-card'), card => card.getBoundingClientRect().bottom));
        return document.querySelector('.bottom-scroller-bar').getBoundingClientRect().top - bottom;
    });
    assert(gap >= 15, `Expected a gap above the pagination divider, got ${gap}px`);
}

async function assertCoverRecovery(page, base) {
    const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=', 'base64');
    const counts = new Map();
    const unavailable = new Map();
    let brief;
    await page.route('**/cover/by-uid?**', async route => {
        const url = route.request().url();
        counts.set(url, (counts.get(url) || 0) + 1);
        const status = unavailable.get(url) || 200;
        if (url === brief) unavailable.delete(brief);
        await route.fulfill({status, contentType: 'image/png', body: status === 200 ? png : Buffer.alloc(0)});
    });
    await page.goto(base + '/#/books');
    const covers = page.locator('.library-result-card .book-cover');
    await covers.nth(3).locator('img').waitFor();
    const urls = await covers.evaluateAll(nodes => nodes.slice(0, 4).map(node => node.querySelector('img').src));
    assert.equal(new Set(urls).size, 4);
    const [first, sleeping, missing, healthy] = urls;
    brief = first;
    const decoded = url => page.waitForFunction(src => [...document.images].some(img => img.src === src && img.naturalWidth > 0), url, {timeout: 6500});
    await Promise.all(urls.map(decoded));
    unavailable.set(brief, 503);
    unavailable.set(sleeping, 503);
    unavailable.set(missing, 404);
    counts.clear();
    await Promise.all([
        ...[sleeping, missing].map(url => page.waitForResponse(r => r.url() === url && counts.get(url) === 2, {timeout: 6500})),
        page.reload(),
    ]);
    await Promise.all([decoded(brief), decoded(healthy)]);
    await covers.nth(1).locator('.book-cover__placeholder').waitFor();
    await covers.nth(2).locator('.book-cover__placeholder').waitFor();
    const healthyRequests = counts.get(healthy);
    await pause(2500);
    assert.equal(counts.get(missing), 2, 'A missing cover must not poll the server');
    unavailable.delete(sleeping);
    await Promise.all([
        page.waitForResponse(r => r.url() === missing && r.status() === 404),
        page.evaluate(() => document.dispatchEvent(new Event('visibilitychange'))),
    ]);
    await decoded(sleeping);
    await covers.nth(2).locator('.book-cover__placeholder').waitFor();
    unavailable.delete(missing);
    await page.evaluate(() => window.dispatchEvent(new Event('online')));
    await decoded(missing);
    assert.equal(counts.get(healthy), healthyRequests, 'A healthy cover stays loaded during recovery');
}

async function assertPosition(locator, before) {
    const after = await locator.boundingBox();
    assert(after && before && Math.abs(before.x - after.x) <= 1 && Math.abs(before.y - after.y) <= 1,
        `Expected stable position, got ${JSON.stringify({before,after})}`);
}

function holdReply() {
    let resolve;
    const intercepted = new Promise(done => {resolve = done;});
    return {resolve, async wait() {
        let timeout;
        try {
            return await Promise.race([intercepted, new Promise((_, reject) => {
                timeout = setTimeout(() => reject(new Error('Expected library reply to be intercepted')), 10000);
            })]);
        } finally {
            clearTimeout(timeout);
        }
    }};
}

async function archive(file, entries) {
    const zip = new yazl.ZipFile();
    const output = fs.createWriteStream(file);
    const completed = require('stream/promises').pipeline(zip.outputStream, output);
    for (const [name, content] of entries) zip.addBuffer(Buffer.from(content), name);
    zip.end(); await completed;
}

async function fixture(directory) {
    await fs.ensureDir(directory);
    const seedBooks = [
        ['Джордж Оруэлл', '«1984» и эссе разных лет'], ['Лев Толстой', 'Косточка'], ['Иван Тургенев', 'Ася'],
        ['Александр Пушкин', 'Капитанская дочка'], ['Михаил Булгаков', 'Белая гвардия'], ['Антон Чехов', 'Рассказы'],
        ['Николай Гоголь', 'Мёртвые души'], ['Фёдор Достоевский', 'Белые ночи'], ['Михаил Лермонтов', 'Герой нашего времени'],
        ['Александр Грин', 'Алые паруса'], ['Иван Гончаров', 'Обломов'], ['Лев Толстой', 'После бала'],
    ];
    const books = Array.from({length: 3}, (_, edition) => seedBooks.map(([author, title]) => [author, edition ? `${title} · Издание ${edition + 1}` : title])).flat();
    const date = new Date().toISOString().slice(0, 10);
    const rows = books.map(([author, title], index) => [author + ':', 'prose_classic:', title, index % 4 === 0 ? 'Избранные произведения' : '', String(index % 4 + 1), String(index + 1), '100', String(index + 1), '0', 'fb2', date, 'ru', '4', ''].join('\x04'));
    const epubFile = path.join(directory, 'source.epub');
    await require('./epub-fb2-tests').fixture(epubFile);
    const epub = await fs.readFile(epubFile);
    rows.push(['Тестовый Автор:', 'prose_classic:', 'Я. Книга EPUB', '', '', '37', String(epub.length), '37', '0', 'epub', date, 'ru', '4', ''].join('\x04'));
    await archive(path.join(directory, 'sample.inpx'), [['collection.info', 'Библиотека для проверки интерфейса\n'], ['version.info', '20261104'], ['sample.inp', rows.join('\n') + '\n']]);
    await archive(path.join(directory, 'sample.zip'), books.map(([author, title], index) => [`${index + 1}.fb2`, `<?xml version="1.0" encoding="utf-8"?><FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0"><description><title-info><genre>prose_classic</genre><author><first-name>${author}</first-name></author><book-title>${title}</book-title><date value="2025-01-01">2025</date><annotation><p>Книга для проверки интерфейса INPX Reader.</p></annotation><lang>ru</lang></title-info></description><body><section id="chapter"><title><p>Глава первая</p></title>${Array.from({length: 120}, (_, i) => `<p>Абзац ${i + 1}. За окном начиналось утро. Это текст тестовой библиотеки для проверки чтения, сохранения позиции и возвращения к книге.</p>`).join('')}</section></body></FictionBook>`]).concat([['37.epub', epub]]));
    await fs.writeJson(path.join(directory, 'config.json'), {loggingEnabled: false, adminPassword: 'appearance-local-test',
        allowAnonymousAccess: true, onlineReaderEnabled: true, discovery: {enabled: true}});
}

async function assertPersonalization(browser, base) {
    const page = await browser.newPage({serviceWorkers: 'block', viewport: {width: 1440, height: 1000}});
    try {
        const paletteSaved = holdReply(), followSaved = holdReply();
        page.on('websocket', socket => socket.on('framereceived', ({payload}) => {
            let reply;
            try { reply = JSON.parse(payload); } catch { return; }
            if (reply.uiPreferences?.uiTheme === 'eink') paletteSaved.resolve();
            if (reply.preferences?.followAppTheme === true) followSaved.resolve();
        }));
        await page.addInitScript(() => {
            if (!localStorage.getItem('vuex'))
                localStorage.setItem('vuex', JSON.stringify({settings: {bookClickAction: 'reader'}}));
        });
        await page.goto(base + '/#/profile');
        const panel = page.locator('.profile-section .theme-panel');
        const follow = panel.getByRole('switch', {name: 'Тема читалки следует за приложением'});
        await panel.getByRole('button', {name: 'Светлая', exact: true}).click();
        await panel.getByRole('button', {name: 'AMOLED', exact: true}).click();
        const {rgbToHex, contrastRatio} = require('../shared/UiThemes');
        for (const accent of ['', '#ffee00']) {
            if (accent) await panel.locator('input[type=color]').fill(accent);
            const colors = await page.locator('.library-nav-link.is-active:visible').first().evaluate(node => {
                const style = getComputedStyle(node);
                return [style.color, style.backgroundColor];
            });
            const hex = colors.map(color => {
                const [r, g, b] = color.match(/\d+/g).map(Number);
                return rgbToHex({r, g, b});
            });
            assert(contrastRatio(...hex) >= 4.5, `Active link contrast for ${colors}`);
        }
        const eink = panel.getByRole('button', {name: 'E-Ink', exact: true});
        await eink.click();
        await panel.getByRole('button', {name: 'Тёмная', exact: true}).click();
        await follow.click();
        await page.getByRole('link', {name: 'Каталог', exact: true}).click();
        const book = page.locator('.library-result-card').filter({has: page.getByRole('button', {name: /^Читать: /})}).first();
        await book.getByRole('button', {name: 'Информация о книге', exact: true}).click();
        const info = page.locator('[data-dialog-kind="book-info"]');
        await info.waitFor();
        await info.getByRole('button', {name: 'Закрыть окно'}).click();
        await book.locator('.library-result-card__title').click();
        await page.waitForURL(/#\/reader\?bookUid=/);
        await page.locator('.reader-theme-eink').waitFor();
        await page.locator('button').filter({has: page.locator('.la-sliders-h')}).click();
        await page.getByRole('button', {name: 'AMOLED', exact: true}).click();
        await page.locator('.reader-theme-oled').waitFor();
        await page.goto(base + '/#/profile');
        await follow.waitFor();
        assert.equal(await follow.getAttribute('aria-checked'), 'false');
        await follow.click();

        await page.getByRole('region', {name: 'Текущий профиль'}).getByRole('button', {name: 'Войти'}).click();
        await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('admin');
        await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('appearance-local-test');
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        assert.equal(await follow.getAttribute('aria-checked'), 'false', 'Guest theme must stay scoped to the guest');
        assert.equal(await eink.getAttribute('aria-pressed'), 'false', 'Guest palette must not replace the profile palette');
        await eink.click();
        await paletteSaved.wait();
        await follow.click();
        await followSaved.wait();
        await page.reload();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        assert.equal(await eink.getAttribute('aria-pressed'), 'true', 'Profile palette persists across a reload');
        assert.equal(await follow.getAttribute('aria-checked'), 'true');
        await page.goto(base + '/#/reader');
        await page.locator('.reader-theme-eink').waitFor();
        await page.locator('.reader-home-theme').getByRole('button', {name: 'AMOLED', exact: true}).click();
        await page.locator('.reader-theme-oled').waitFor();
        await page.goto(base + '/#/profile');
        await panel.getByRole('switch', {name: 'Тема читалки следует за приложением', checked: false}).waitFor();
        await page.reload();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        assert.equal(await follow.getAttribute('aria-checked'), 'false', 'Manual reader theme persists in the profile');
    } finally {
        await page.close();
    }
}

if (require.main === module) (async() => {
    const directory = process.env.INPX_ARTIFACT_DIR || await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-appearance-'));
    await fs.ensureDir(directory);
    let browser, child, output = '';
    const artifacts = [];
    try {
        const library = path.join(directory, 'library'); await fixture(library);
        const dataDir = path.join(directory, 'data'); await fs.copy(path.join(require('../build/dist-dir'), 'tmp/public'), path.join(dataDir, 'public'));
        const port = await unusedPort(), base = `http://127.0.0.1:${port}`;
        child = spawn(process.execPath, [path.resolve('server'), `--data-dir=${dataDir}`, `--config=${library}/config.json`, `--lib-dir=${library}`, `--port=${port}`, '--host=127.0.0.1'],
            {windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'], env: {...process.env, INPX_TTS_ENABLED: 'false',
                INPX_LIBRARY_SOURCES: '', LIBRARY_SOURCES: '', INPX_ADMIN_PASSWORD: 'appearance-local-test', INPX_REQUIRE_AUTH: 'false', INPX_AUTH_MODE: 'local', INPX_ALLOW_ANONYMOUS_ACCESS: 'true'}});
        for (const stream of [child.stdout, child.stderr]) stream.on('data', data => {output = (output + data).slice(-10000);});
        let ready = false;
        for (let i = 0; i < 120; i++) {
            try {const response = await fetch(base + '/ready'); ready = response.ok && (await response.json()).ready;} catch { /* Starting. */ }
            if (ready || child.exitCode !== null) break;
            await pause(500);
        }
        assert(ready, output);
        browser = await chromium.launch({headless: true, executablePath: process.env.INPX_CHROMIUM_PATH || undefined});
        const coverPage = await browser.newPage({viewport: {width: 1440, height: 1000}, serviceWorkers: 'block'});
        try {await assertCoverRecovery(coverPage, base);} finally {await coverPage.close();}
        const page = await browser.newPage({viewport: {width: 1440, height: 1000}}), errors = [], actions = [];
        let readingFailure = '', recommendationMode = 'full', recommendationBook = null, heldRecommendation = null;
        let favoritesFixture = null, readingReplies = null;
        const overviewPreviews = [], pinWrites = [], deliveries = [];
        let testDelivery = false;
        // The Node fixture listens only on loopback. Simulate the Rust server's
        // connection hints without exposing the test library to the local network.
        const lanHost = '192.168.10.2', lanUrl = `http://${lanHost}:${port}/`;
        let loopbackOnly = false;
        await page.routeWebSocket('**/ws', socket => {
            const configRequests = new Map();
            const server = socket.connectToServer(), bookRequests = new Set(), authorRequests = new Set(), pinRequests = new Set(), heldReplies = new Map();
            socket.onMessage(message => {
                try {
                    const request = JSON.parse(String(message));
                    if (request.action === 'get-config') configRequests.set(request.requestId, testDelivery);
                    if (request.action === 'get-app-connection') {
                        socket.send(JSON.stringify({requestId:request.requestId,_rok:1}));
                        socket.send(JSON.stringify({requestId:request.requestId,url:null,opdsRoot:'/opds',
                            addresses:loopbackOnly ? [] : [lanHost],loopbackOnly}));
                        return;
                    }
                    if (['send-book-email','send-book-telegram'].includes(request.action)) {
                        deliveries.push({action:request.action,bookUid:request.bookUid,format:request.format});
                        socket.send(JSON.stringify({requestId:request.requestId,_rok:1}));
                        socket.send(JSON.stringify({requestId:request.requestId,success:true}));
                        return;
                    }
                    if (request.action === 'get-book-preview') overviewPreviews.push(request.bookUid);
                    if (request.action === 'get-discovery-shelves' && request.recommendationsOnly && recommendationBook) {
                        socket.send(JSON.stringify({requestId:request.requestId,_rok:1}));
                        const reply = () => socket.send(JSON.stringify({requestId:request.requestId,shelves:recommendationMode === 'empty' ? []
                            : [{id:'similar-books',items:[recommendationBook]}]}));
                        if (recommendationMode === 'hold') heldRecommendation = reply;
                        else reply();
                        return;
                    }
                    if (readingFailure && ['get-mobile-home', 'get-user-reading-library'].includes(request.action)) {
                        socket.send(JSON.stringify({requestId: request.requestId, _rok: 1}));
                        socket.send(JSON.stringify({requestId: request.requestId, error: readingFailure}));
                        return;
                    }
                    if (favoritesFixture && ['get-library-follows', 'change-library-follow'].includes(request.action)) {
                        socket.send(JSON.stringify({requestId:request.requestId,_rok:1}));
                        const fixture = favoritesFixture;
                        if (request.action === 'change-library-follow' && request.operation === 'seen-books') {
                            const seen = request.payload?.bookUids || [];
                            fixture.writes.push(seen);
                            fixture.books = fixture.books.filter(book => !seen.includes(book._uid));
                        }
                        const {offset = 0, limit = 0, autoRefresh} = request.options || request.payload || {};
                        if (request.action === 'get-library-follows') fixture.reads.push({offset,limit,autoRefresh});
                        const reply = JSON.stringify({requestId:request.requestId,
                            follows:fixture.follows.map(follow => ({...follow,unread:fixture.books.length})),
                            books:fixture.books.slice(offset, offset + limit), unseenCount:fixture.books.length, truncated:offset + limit < fixture.books.length});
                        const hold = limit > 0 && request.action === 'get-library-follows' ? fixture.hold : null;
                        if (hold) {
                            fixture.hold = null;
                            hold.resolve(() => socket.send(reply));
                        } else socket.send(reply);
                        return;
                    }
                    if (readingReplies?.[request.action]) {
                        heldReplies.set(request.requestId, readingReplies[request.action]);
                        delete readingReplies[request.action];
                    }
                    if (request.action === 'bookSearch') bookRequests.add(request.requestId);
                    if (request.action === 'get-author-info') authorRequests.add(request.requestId);
                    if (request.action === 'set-overview-pinned-shelves') pinRequests.add(request.requestId);
                } catch { /* Forward protocol keepalive frames unchanged. */ }
                server.send(message);
            });
            server.onMessage(message => {
                try {
                    const response = JSON.parse(String(message));
                    if (!response._rok && configRequests.has(response.requestId)) {
                        if (configRequests.get(response.requestId)) Object.assign(response,{telegramShareEnabled:true,emailShareEnabled:true});
                        configRequests.delete(response.requestId);
                        if (response.clientApi) response.clientApi.features.push('appConnection');
                        message = JSON.stringify(response);
                    }
                    if (!response._rok && heldReplies.has(response.requestId)) {
                        heldReplies.get(response.requestId).resolve(() => socket.send(message));
                        heldReplies.delete(response.requestId);
                        return;
                    }
                    if (!response._rok && pinRequests.delete(response.requestId)) pinWrites.push(response);
                    if (bookRequests.has(response.requestId) && !response._rok) {
                        bookRequests.delete(response.requestId);
                        if (!response.error) {response.totalFound = 661301; socket.send(JSON.stringify(response)); return;}
                    }
                    if (authorRequests.has(response.requestId) && !response._rok) {
                        authorRequests.delete(response.requestId);
                        // Hold the real response briefly to verify the loading UI.
                        setTimeout(() => socket.send(message), 800); return;
                    }
                } catch { /* Forward non-JSON frames unchanged. */ }
                socket.send(message);
            });
        });
        page.on('pageerror', error => errors.push(error.message));
        page.on('console', message => {if (message.text().includes('Failed to resolve component')) errors.push(message.text());});
        page.on('websocket', socket => socket.on('framesent', frame => {try {actions.push(JSON.parse(frame.payload).action);} catch { /* Binary. */ }}));
        const screenshot = async name => {const file = path.join(directory, name + '.png'); await page.screenshot({path: file, animations: 'disabled'}); artifacts.push(file);};
        const api = async source => page.evaluate(async source => {
            const settings = JSON.parse(localStorage.getItem('vuex') || '{}').settings || {};
            const socket = new WebSocket(`${location.protocol === 'https:' ? 'wss:' : 'ws:'}//${location.host}/ws`);
            await new Promise((resolve, reject) => {socket.onopen = resolve; socket.onerror = reject;});
            let sequence = 0, csrfToken = '';
            const request = data => new Promise((resolve, reject) => {
                const requestId = `fixture-${++sequence}`;
                const timer = setTimeout(() => {socket.removeEventListener('message', receive); reject(new Error('Fixture API timeout'));}, 10000);
                function receive(event) {
                    const response = JSON.parse(event.data);
                    if (response.requestId !== requestId || response._rok) return;
                    clearTimeout(timer); socket.removeEventListener('message', receive);
                    if (response.error) reject(new Error(response.error)); else resolve(response);
                }
                socket.addEventListener('message', receive);
                socket.send(JSON.stringify({...data, requestId, csrfToken, userId: settings.currentUserId,
                    profileAccessToken: settings.profileAccessToken, accessToken: settings.accessToken}));
            });
            try {
                csrfToken = (await request({action: 'get-config'})).csrfToken;
                return await new Function('root', `return (async()=>{${source}})()`)({api: {
                    request,
                    search: (from, query) => request({action: 'search', from, query}),
                    updateReaderProgress: (bookUid, progress) => request({action: 'update-reader-progress', bookUid, progress}),
                }});
            } finally {socket.close();}
        }, source);
        await page.goto(base + '/#/?lang=ru');
        await page.locator('.catalog-search-panel').waitFor();
        await page.waitForURL(url => /^#\/(?:books)?(?:\?|$)/.test(url.hash));
        await page.getByRole('link', {name: 'Профиль', exact: true}).click();
        await page.getByRole('region', {name: 'Текущий профиль'}).getByRole('button', {name: 'Войти', exact: true}).click();
        await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('admin');
        await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('appearance-local-test');
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        const indexedBooks = await api(`const response = await root.api.search('title', {lang:'ru',limit:40}); return response.found.flatMap(item=>item.books||[]);`);
        const uids = indexedBooks.map(book => book._uid);
        assert(uids.length >= 9, 'Fixture must contain real indexed books');
        recommendationBook = {...indexedBooks[8], libraryRating:{value:4.63,count:128}};
        await api(`const uids=${JSON.stringify(uids)}; for(let i=0;i<4;i++) await root.api.updateReaderProgress(uids[i], {percent:[.34,.14,.01,1][i],sectionId:'chapter'}); return true;`);

        await page.getByRole('button', {name: 'Настройки библиотеки', exact: true}).click();
        const desktopSettings = page.locator('.library-dialog-card[data-dialog-kind="settings"]');
        await desktopSettings.waitFor();
        assert.equal(await desktopSettings.locator('.settings-group[open]').count(), 0);
        await desktopSettings.screenshot({path:path.join(directory,'settings-desktop.png')});
        await page.getByRole('tab',{name:'Управление сервером'}).click();
        await page.getByRole('button',{name:'Библиотека',exact:true}).click();
        await desktopSettings.getByRole('button', {name:/Внешний источник витрины/}).click();
        const sourceDialog = page.locator('.library-dialog-card').filter({has:page.getByText('Тип источника', {exact:true})});
        await sourceDialog.waitFor();
        for (const source of ['Нет', 'Веб-витрина']) {
            await sourceDialog.getByRole('combobox').first().click();
            await page.getByRole('option', {name:source, exact:true}).click();
            for (const width of [717, 320]) {
                await page.setViewportSize({width, height:640});
                const body = sourceDialog.locator('.dialog-body');
                const dimensions = await body.evaluate(el => ({width:el.clientWidth, content:el.scrollWidth}));
                assert(dimensions.content <= dimensions.width,
                    `External source "${source}" overflows at ${width}px: ${JSON.stringify(dimensions)}`);
            }
        }
        await sourceDialog.getByRole('button', {name:'Удалить источник',exact:true}).click();
        await page.setViewportSize({width:1440, height:1000});
        await sourceDialog.getByRole('button', {name:'Закрыть окно',exact:true}).click();
        await desktopSettings.getByRole('tab',{name:'Личные настройки'}).click();
        await page.locator('summary').filter({hasText:'Каталог и карточки'}).click();
        for (const name of ['Автоматически загружать отзывы и оценки', 'Автоматически загружать сведения об авторе']) {
            const option = page.getByRole('checkbox', {name, exact:true});
            assert.equal(await option.getAttribute('aria-checked'), 'false'); await option.click();
        }
        await page.waitForFunction(() => {const s = JSON.parse(localStorage.getItem('vuex') || '{}').settings; return s?.autoLoadBookReviews && s?.autoLoadAuthorInfo;});
        await page.reload(); await page.getByRole('navigation', {name: 'Разделы библиотеки'}).waitFor();
        await page.getByRole('button', {name: 'Настройки библиотеки', exact: true}).click();
        await page.locator('summary').filter({hasText:'Каталог и карточки'}).click();
        for (const name of ['Автоматически загружать отзывы и оценки', 'Автоматически загружать сведения об авторе']) {
            const option = page.getByRole('checkbox', {name, exact:true});
            assert.equal(await option.getAttribute('aria-checked'), 'true', 'Opt-in persists'); await option.click();
        }
        await page.locator('.library-dialog-card[data-dialog-kind="settings"]').getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await page.getByRole('navigation', {name: 'Разделы библиотеки'}).waitFor();
        const appPromo = page.getByRole('button',{name:'Скачать или подключить INPX Reader',exact:true});
        await appPromo.waitFor();
        const promoBox=await appPromo.boundingBox(),profileBox=await page.getByRole('link',{name:'Открыть мой профиль',exact:true}).boundingBox();
        assert(promoBox.height<=96,'The sidebar app block remains compact');
        assert(promoBox.y+promoBox.height<=profileBox.y,'The app QR stays above the account in the sidebar');
        await appPromo.click();
        const appDialog=page.locator('.app-connect-card');await appDialog.waitFor();
        const downloadChoice=appDialog.getByRole('button',{name:'Скачать приложение',exact:true});
        assert.equal(await downloadChoice.getAttribute('aria-pressed'),'true');
        const downloadQr=appDialog.getByRole('img',{name:'QR-код скачивания INPX Reader для Android',exact:true});await downloadQr.waitFor();await downloadQr.evaluate(image=>image.decode());
        assert.equal(await downloadQr.evaluate(image=>image.complete&&image.naturalWidth>0),true);
        assert.equal(await appDialog.getByRole('link',{name:'Открыть загрузки Android',exact:true}).getAttribute('href'),require('../shared/AppConnection').downloadUrl);
        await screenshot('app-download-light-1440');
        await appDialog.getByRole('button',{name:'Подключить к серверу',exact:true}).click();
        const serverQr=appDialog.getByRole('img',{name:'QR-код адреса сервера INPX',exact:true});await serverQr.waitFor();
        assert((await serverQr.getAttribute('src')).startsWith('data:image/png'));
        const connectionAddress=appDialog.locator('.app-connect-address');
        assert.equal(await connectionAddress.innerText(),lanUrl);
        await screenshot('app-connect-light-1440');
        const readerCode=await serverQr.getAttribute('src');
        await appDialog.getByRole('button',{name:'OPDS',exact:true}).click();
        await serverQr.waitFor();
        assert.equal(await connectionAddress.innerText(),lanUrl+'opds');
        assert.notEqual(await serverQr.getAttribute('src'),readerCode);
        await appDialog.getByRole('button',{name:'Браузер',exact:true}).click();
        await serverQr.waitFor();
        assert.equal(await connectionAddress.innerText(),lanUrl);
        assert.notEqual(await serverQr.getAttribute('src'),readerCode);
        await downloadChoice.click();await downloadQr.waitFor();
        assert.equal(await appDialog.locator('.app-connect-address').count(),0,'Download mode does not retain the server address');
        await appDialog.getByRole('button',{name:'Закрыть подключение',exact:true}).click();await appDialog.waitFor({state:'hidden'});
        await page.getByRole('button',{name:'Скрыть QR-код приложения',exact:true}).click();
        assert.equal(await appPromo.count(),0);
        await page.reload();await page.getByRole('navigation',{name:'Разделы библиотеки'}).waitFor();
        assert.equal(await appPromo.count(),0,'Hiding the app block persists after reload');
        await page.getByRole('button',{name:'Настройки библиотеки',exact:true}).click();
        const appearanceSettings=page.locator('.library-dialog-card[data-dialog-kind="settings"]');
        await appearanceSettings.locator('summary').filter({hasText:'Приложение и загрузки'}).click();
        const appSwitch=appearanceSettings.getByRole('checkbox',{name:'QR-код приложения в боковом меню',exact:true});
        assert.equal(await appSwitch.getAttribute('aria-checked'),'false');
        loopbackOnly=true;
        await appearanceSettings.getByRole('button',{name:'Открыть QR',exact:true}).click();await appDialog.waitFor();
        await downloadChoice.waitFor();await appDialog.getByRole('button',{name:'Подключить к серверу',exact:true}).waitFor();
        await appDialog.getByRole('alert').waitFor();
        assert.match(await appDialog.getByRole('alert').innerText(),/только с этого компьютера/);
        assert.equal(await serverQr.count(),0);
        assert.equal(await connectionAddress.count(),0);
        loopbackOnly=false;
        await appDialog.getByRole('button',{name:'Закрыть подключение',exact:true}).click();await appDialog.waitFor({state:'hidden'});
        assert.equal(await appSwitch.getAttribute('aria-checked'),'false','Opening the QR from settings does not restore the pinned block');
        await appSwitch.click();
        await screenshot('app-promo-settings-light-1440');
        await appearanceSettings.getByRole('button',{name:'Закрыть окно',exact:true}).click();await appearanceSettings.waitFor({state:'hidden'});
        await page.reload();await appPromo.waitFor();
        assert((await appPromo.boundingBox()).height<=96,'Restoring from settings persists and keeps the compact size');
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await page.locator('.current-book').waitFor();
        await page.getByText('Год: 2025',{exact:true}).waitFor();
        assert.equal(await page.locator('.current-book__genres').innerText(),'Жанр: Классическая проза');
        assert.deepEqual([...new Set(overviewPreviews)],[uids[2]],'Only the current book loads missing metadata, not the rest of the history');
        assert.equal(await page.locator('.current-book .book-cover-rating').getAttribute('aria-label'),'Оценка библиотеки: 4 из 5','The reading summary carries the existing INPX rating');
        await page.locator('.book-shelf').first().waitFor();
        await page.waitForFunction(() => !document.querySelector('.overview-loading'));
        const recommendations = page.locator('#recommended-books-heading');
        const rating = page.locator('.book-shelf').filter({has:recommendations}).locator('.book-cover-rating');
        await rating.waitFor();assert.equal(await rating.getAttribute('aria-label'),'Оценка читателей: 4,6 из 5 · 128 оценок');
        assert.equal(await rating.locator('small').innerText(),'128 оц.');
        await recommendations.waitFor();await screenshot('overview-recommendations-light-1440');
        recommendationMode = 'empty';await page.getByRole('button', {name:'Обновить',exact:true}).click();
        await recommendations.waitFor({state:'hidden'});
        assert(await page.getByRole('heading',{name:/Новинки/}).count(), 'Empty recommendations leave global shelves visible');
        recommendationMode = 'hold';await page.getByRole('button', {name:'Обновить',exact:true}).click();
        for(let i=0;i<100&&!heldRecommendation;i++)await pause(30);assert(heldRecommendation);
        assert.equal(await recommendations.count(),0);assert(await page.locator('.current-book').isVisible());
        const localNewest = page.getByRole('heading',{name:/Новинки/}).first();
        await localNewest.waitFor();
        const newestBox = await localNewest.boundingBox();
        recommendationBook = {...recommendationBook,librate:0,libraryRating:null};
        recommendationMode = 'full';heldRecommendation();heldRecommendation = null;await recommendations.waitFor();
        await assertPosition(localNewest, newestBox);
        assert.equal(await rating.count(),0,'An unrated book never receives a fabricated score');
        assert(await page.locator('.book-shelf').count() >= 2, 'Home must render server discovery shelves in addition to recent books');
        assert(await page.getByRole('heading', {name: /Новинки/}).count() >= 1, 'Server shelf titles must reach the UI');
        assert.equal(await page.locator('.current-book progress').getAttribute('value'), '0.01', 'Most recently opened unfinished book is current');
        const currentTitle = await page.locator('.current-book__title').innerText();
        assert.equal(await page.locator('#recent-books-heading').locator('..').locator('..').getByRole('button', {name: `Открыть карточку: ${currentTitle}`, exact: true}).count(), 0, 'Current book is not repeated in recents');
        for (const cover of [page.locator('.current-book__cover'), page.locator('.book-tile__open').first()]) {
            const previousUrl = page.url();
            await cover.click();
            await page.locator('.library-book-actions').waitFor();
            assert.equal(page.url(), previousUrl, 'Cover previews the book without replacing the current page');
            const preview = page.locator('.library-dialog-card[data-dialog-kind="book"]');
            await preview.getByRole('button', {name: 'Поделиться книгой', exact: true}).click();
            assert((await page.getByRole('menuitem', {name: 'Открыть страницу книги', exact: true}).getAttribute('href')).includes('#/book?bookUid='));
            await page.keyboard.press('Escape');
            await screenshot('book-preview-light-1440');
            await preview.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
            await preview.waitFor({state: 'hidden'});
            await page.locator('.current-book').waitFor();
        }
        assert.equal(actions.filter(action => ['get-author-info', 'get-book-reviews'].includes(action)).length, 0,
            'Cards do not load optional details by default');
        await page.locator('.current-book__cover').click();
        await page.getByRole('button', {name: 'Поделиться книгой', exact: true}).click();
        await page.getByRole('menuitem', {name: 'Открыть страницу книги', exact: true}).click();
        await page.locator('.catalog-book-details').waitFor();
        await page.getByRole('tab', {name:'Отзывы и оценки', exact:true}).click();
        const emptyReviews = page.locator('.reviews-block').getByText('В библиотеке пока нет отзывов.', {exact:true});
        await emptyReviews.waitFor();
        assert.equal(actions.filter(action => action === 'get-book-reviews').length, 1);
        assert(!actions.includes('external-reviews'), 'Opening reviews must not send the book title to external providers');
        await page.getByRole('tab', {name:'Об авторе', exact:true}).click();
        await page.locator('.author-tab-wrap .loading-state').waitFor();
        assert.equal(await page.locator('.author-tab-wrap .icon-rotate').count(), 0, 'The author uses the shared loading state');
        assert.equal(await page.locator('.info-tabs.bg-grey-4').count(), 0, 'Tabs use theme variables instead of the old grey strip');
        await screenshot('author-loading-light-1440');
        await page.getByText('Информация об авторе не найдена.', {exact:true}).waitFor();
        await screenshot('author-empty-light-1440');
        assert.equal(actions.filter(action => action === 'get-author-info').length, 1);
        await page.getByRole('tab', {name:'Отзывы и оценки', exact:true}).click();
        await emptyReviews.waitFor();
        assert.equal(actions.filter(action => action === 'get-book-reviews').length, 1, 'Changing tabs reuses current details');
        assert(!actions.includes('external-reviews'), 'Returning to reviews must not trigger an external lookup');
        await page.goBack(); await page.locator('.current-book').waitFor();

        await page.getByRole('link', {name: 'Открыть мой профиль', exact: true}).focus();
        await page.keyboard.press('Enter');
        await page.getByRole('heading', {name: 'Профиль', exact: true}).waitFor();
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        for (const [width, height] of [[3415, 1440], [2560, 1440], [1440, 1000], [900, 1000], [390, 844], [320, 780]]) {
            await page.setViewportSize({width, height}); await pause(200);
            const geometry = await page.evaluate(() => {
                const main = document.querySelector('.library-shell__main'), page = document.querySelector('.library-page');
                return {viewport: innerWidth, documentWidth: document.documentElement.scrollWidth, mainWidth: main.clientWidth, pageWidth: page.scrollWidth,
                    bodyWidth: document.querySelector('.library-page__body').clientWidth, shelfColumns: getComputedStyle(document.querySelector('.overview-shelves')).gridTemplateColumns.split(' ').length};
            });
            assert(geometry.documentWidth <= width + 1 && geometry.pageWidth <= geometry.mainWidth + 1, JSON.stringify(geometry));
            if (width >= 1800) {
                assert(geometry.bodyWidth >= geometry.mainWidth - 80, 'Overview must use the available width');
                await page.waitForFunction(() => {
                    const heading = document.querySelector('[id^="shelf-newest"]');
                    const strip = heading?.closest('.book-shelf')?.querySelector('.book-shelf__strip');
                    if (!strip) return false;
                    const rect = strip.getBoundingClientRect();
                    const fullCards = [...strip.children].filter(card => card.getBoundingClientRect().right <= rect.right + 1);
                    return fullCards.length > 8 && rect.right - fullCards.at(-1).getBoundingClientRect().right < 12;
                });
            }
            if (width >= 900) {
                assert(await page.locator('.library-shell__nav-bottom strong').evaluate(node => node.scrollWidth <= node.clientWidth), 'Profile name is not clipped');
                assert(await page.locator('.library-shell__nav-bottom small').evaluate(node => node.getBoundingClientRect().height <= 16 && node.scrollWidth <= node.clientWidth), 'Profile subtitle fits on one line');
            }
            assert.equal(geometry.shelfColumns, 1, 'Every discovery shelf gets a full row');
            const recent = page.locator('.book-shelf').filter({has: page.locator('#recent-books-heading')});
            if (width >= 1100) {
                const currentBox = await page.locator('.current-book').boundingBox(), recentBox = await recent.boundingBox();
                const row = await page.locator('.overview-reading--paired').boundingBox();
                assert(Math.abs(recentBox.x + recentBox.width - row.x - row.width) <= 1, 'Recent books reach the right edge of the reading row');
                assert(Math.abs(currentBox.height - recentBox.height) < 1, 'Current and recent reading blocks have equal heights');
                assert(Math.abs(currentBox.y + currentBox.height - recentBox.y - recentBox.height) < 1, 'Reading blocks align along their lower edge');
                assert(currentBox.width >= 320 && currentBox.width > (await recent.locator('.book-tile').first().boundingBox()).width * 2,
                    'The current book keeps its wide card layout');
            }
            const heading = await recent.locator('h2').boundingBox(), all = await recent.getByRole('link', {name: 'Все', exact: true}).boundingBox();
            assert(all.x - heading.x - heading.width < 24, 'All stays next to its shelf title');
            if (await recent.locator('.book-shelf__strip').evaluate(node => node.scrollWidth <= node.clientWidth + 2))
                assert.equal(await recent.locator('.book-shelf__actions').count(), 0, 'Short shelves have no detached arrows');
            await screenshot(`shelves-light-${width}`);
        }
        await page.setViewportSize({width: 390, height: 844});
        await page.getByRole('button', {name: 'Включить тёмную тему', exact: true}).click();
        await pause(400);
        assert.equal(await page.locator('.library-brand').innerText(), 'INPX Web');
        assert.equal(await page.locator('.library-brand__mark').evaluate(node => node.complete && node.naturalWidth > 0), true, 'Android application icon loads');
        await screenshot('shelves-dark-390');
        await page.setViewportSize({width:1440,height:1000});await screenshot('shelves-dark-1440-ratings-app');
        await page.setViewportSize({width:320,height:844});
        await page.locator('.library-shell__app-mobile').getByRole('button',{name:'Подключить приложение',exact:true}).click();
        await serverQr.waitFor();await downloadChoice.click();await downloadQr.waitFor();
        const appBox=await appDialog.boundingBox();assert(appBox.x>=0&&appBox.x+appBox.width<=321,'Both app choices fit a narrow phone');
        await screenshot('app-download-dark-320');
        await appDialog.getByRole('button',{name:'Закрыть подключение',exact:true}).click();await appDialog.waitFor({state:'hidden'});
        await page.setViewportSize({width:390,height:844});
        await page.locator('.current-book__caption').getByRole('button', {name: /^Действия с книгой/}).click();
        await page.locator('.library-book-actions').waitFor();
        const dialog = page.locator('.library-dialog-card[data-dialog-kind="book"]');
        assert((await dialog.boundingBox()).height < 700, 'The action card must fit the phone without reserved poster space');
        await screenshot('book-preview-dark-390');
        assert.equal(await dialog.locator('.book-actions-secondary, .book-actions-card-link').count(), 0);
        await dialog.getByRole('button', {name: 'Быстрые действия', exact: true}).click();
        await page.getByRole('menuitem', {name: 'Отметить прочитанной', exact: true}).waitFor();
        assert.equal(await page.getByRole('menuitem', {name: 'Снять отметку', exact: true}).count(), 0);
        await page.keyboard.press('Escape');
        await page.getByRole('button', {name: 'Полное описание', exact: true}).click();
        const fullDialog = page.locator('.library-dialog-card[data-dialog-kind="book-info"]');
        await fullDialog.getByText('Книга для проверки интерфейса INPX Reader.', {exact: true}).waitFor();
        await fullDialog.getByRole('button', {name: 'Назад к книге', exact: true}).click();
        await dialog.waitFor();
        await dialog.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        assert.equal(await page.locator('body').getAttribute('data-catalog-appearance'), 'shelves');
        const initialBooks = holdReply();
        readingReplies = {'get-user-reading-library':initialBooks};
        await page.getByRole('link', {name: 'Мои книги', exact: true}).click();
        const booksResults = page.locator('.books-results');
        const firstBook = booksResults.locator('.book-tile').first();
        await booksResults.getByRole('status', {name: 'Загружаем книги', exact: true}).waitFor();
        assert.equal(await booksResults.getByRole('heading', {name: 'Здесь пока нет книг', exact: true}).count(), 0);
        const initialBox = await booksResults.boundingBox();
        (await initialBooks.wait())();
        await firstBook.waitFor();
        await assertPosition(firstBook, initialBox);

        const search = page.getByRole('textbox', {name: 'Найти среди моих книг', exact: true});
        const searchedBooks = holdReply(), retainedBook = await firstBook.boundingBox();
        readingReplies = {'get-user-reading-library':searchedBooks};
        await search.fill(indexedBooks[2].title);
        const finishSearch = await searchedBooks.wait();
        await assertPosition(firstBook, retainedBook);
        finishSearch();
        await booksResults.locator('[role="status"]').waitFor({state:'hidden'});
        await page.waitForFunction(() => document.querySelector('.books-results')?.getAttribute('aria-busy') === 'false');
        await assertPosition(firstBook, retainedBook);
        readingReplies = null;
        await search.fill('');
        await page.waitForFunction(() => document.querySelectorAll('.books-results .book-tile').length > 1);
        await page.locator('.books-grid .book-tile__open').first().click();
        await page.locator('.library-book-actions').waitFor();
        assert(page.url().includes('#/my-books'), 'The book preview keeps the selected shelf open');
        await page.locator('.library-dialog-card[data-dialog-kind="book"]').getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await page.locator('.books-grid .book-tile').first().waitFor();
        await page.getByRole('link', {name: 'Профиль', exact: true}).click();
        await page.locator('.profile-card').waitFor();
        await screenshot('profile-dark-390');
        for (const [label, kind] of [['Профили и личные настройки', 'profiles'], ['Полки и списки чтения', 'reading-lists']]) {
            await page.getByRole('button', {name: new RegExp('^' + label)}).click();
            const panel = page.locator(`.library-dialog-card[data-dialog-kind="${kind}"]`);
            await panel.waitFor(); await pause(350);
            if (kind === 'profiles') {
                await panel.locator('.profile-card--current .profile-settings').waitFor();
                await panel.getByRole('button', {name:'Чтение', exact:true}).click();
                await panel.getByRole('region', {name:'Книги в чтении'}).getByRole('listitem').first().waitFor();
                assert.equal(await panel.locator('.profile-card--current').getByRole('button', {name: 'Выбрать', exact: true}).count(), 0, 'Current profile cannot be selected again');
                assert.equal(await panel.locator('.opds-link').count(), 0, 'Admin profile is not offered as a public OPDS profile');
                await panel.getByRole('button', {name: 'Новый профиль', exact: true}).click();
                await panel.getByRole('textbox', {name: 'Имя профиля', exact: true}).fill('Отменённый профиль');
                assert.equal(await panel.locator('.profiles-box').count(), 0, 'Creation has its own screen, not a form above the profile list');
                assert.equal(await panel.getByRole('textbox', {name: 'Email для отправки', exact: true}).isVisible(), false, 'Optional creation fields start collapsed');
                await screenshot('profile-create-dark-390');
                await panel.locator('.profile-create-extra summary').click();
                await panel.getByRole('textbox', {name: 'Email для отправки', exact: true}).waitFor();
                const opdsSwitch = panel.getByRole('switch', {name: 'Показывать профиль в OPDS', exact: true});
                for (const enabled of [true, false]) {
                    assert.equal(await opdsSwitch.getAttribute('aria-checked'), String(enabled));
                    const geometry = await opdsSwitch.evaluate(async(node, enabled) => {
                        const thumb = node.querySelector('.q-toggle__thumb');
                        await Promise.all(thumb.getAnimations().map(animation => animation.finished));
                        const track = node.querySelector('.q-toggle__track').getBoundingClientRect();
                        const label = node.querySelector('.q-toggle__label').getBoundingClientRect();
                        const handle = thumb.getBoundingClientRect();
                        return {width: track.width, end: enabled ? track.right - handle.right : handle.left - track.left,
                            alignment: Math.abs(track.top + track.height / 2 - label.top - label.height / 2)};
                    }, enabled);
                    assert(geometry.width <= 36 && Math.abs(geometry.end) <= 3 && geometry.alignment < 1,
                        'The OPDS switch fits its track and aligns with the label: ' + JSON.stringify(geometry));
                    await opdsSwitch.focus();
                    await page.keyboard.press('Space');
                }
                await screenshot('profile-create-expanded-dark-390');
                await panel.getByRole('button', {name: 'Отмена', exact: true}).click();
                await panel.getByRole('button', {name: 'Новый профиль', exact: true}).click();
                assert.equal(await panel.getByRole('textbox', {name: 'Имя профиля', exact: true}).inputValue(), '', 'Cancel clears the unsaved profile');
                await panel.getByRole('textbox', {name: 'Имя профиля', exact: true}).fill('Браузерный профиль');
                await panel.getByRole('textbox', {name: 'Логин', exact: true}).fill('browser-profile');
                await panel.getByRole('textbox', {name: 'Пароль', exact: true}).fill('browser-profile-password');
                await panel.getByRole('button', {name: 'Создать', exact: true}).click();
                const createdProfile = panel.locator('.profile-card').filter({hasText: 'Браузерный профиль'});
                await createdProfile.waitFor();
                await createdProfile.getByRole('button', {name: 'Выбрать', exact: true}).click();
                await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('browser-profile');
                await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('browser-profile-password');
                const loginResult = holdReply(), loginConfig = holdReply();
                readingReplies = {'login-user-profile':loginResult, 'get-config':loginConfig};
                await page.getByRole('button', {name: 'OK', exact: true}).click();
                const switchProfile = panel.getByRole('button', {name: 'Войти в другой профиль', exact: true});
                const releaseLoginResult = await loginResult.wait();
                try {
                    assert(await switchProfile.isDisabled(), 'Profile switching waits for the current credentials to be verified');
                } finally {
                    releaseLoginResult();
                }
                const releaseLoginConfig = await loginConfig.wait();
                try {
                    await panel.locator('.profile-card--current').filter({hasText: 'Браузерный профиль'}).waitFor();
                    assert.equal(await panel.getByRole('button', {name: 'Новый профиль', exact: true}).count(), 0, 'Ordinary profiles cannot manage other profiles');
                    await switchProfile.click();
                    await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('admin', {timeout:5000});
                } finally {
                    releaseLoginConfig();
                    readingReplies = null;
                }
                await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('appearance-local-test');
                await page.getByRole('button', {name: 'OK', exact: true}).click();
                await panel.getByRole('button', {name: 'Новый профиль', exact: true}).waitFor();
                assert.equal(await panel.locator('.dialog-box').evaluate(node => getComputedStyle(node).overflowY), 'visible', 'Only the dialog body scrolls');
                await panel.locator('.profile-card--current').getByRole('button', {name: 'Настройки', exact: true}).click();
                await panel.getByRole('button', {name: 'Сохранить изменения', exact: true}).click();
                await panel.getByRole('button', {name: 'Сохранить изменения', exact: true}).waitFor({state: 'visible'});
                await panel.locator('.profile-card--current').getByRole('button', {name: 'Чтение', exact: true}).click();
                await page.setViewportSize({width: 1440, height: 1000});
                await screenshot('profiles-dark-1440');
                await page.setViewportSize({width: 390, height: 844});
            }
            const bounds = await panel.evaluate(node => ({width: node.clientWidth, scroll: node.scrollWidth, height: node.getBoundingClientRect().height}));
            assert(bounds.scroll <= bounds.width + 1 && bounds.height <= 844 - 24, kind + ' must fit a phone');
            await screenshot(`${kind}-dark-390`);
            await panel.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
            await panel.waitFor({state: 'hidden'});
        }

        const {ordinary, smart} = await api(`
            const request = root.api.request;
            const {list:ordinary} = await request({action:'create-reading-list', name:'Моя первая полка', visibility:'private'});
            await request({action:'update-reading-list-book', listId:ordinary.id, bookUid:${JSON.stringify(uids[0])}, enabled:true});
            const {list:created} = await request({action:'create-reading-list', name:'Мои EPUB', visibility:'opds', filters:{ext:'epub'}});
            const {list:smart} = await request({action:'set-reading-list-visibility', listId:created.id, visibility:'opds', opds:{pinned:true,grouping:'books'}});
            return {ordinary,smart};
        `);
        const pinnedOrder = () => api(`return (await root.api.request({action:'get-overview-pinned-shelves'})).shelfIds;`);
        const publicationSettings = () => api(`
            const {lists} = await root.api.request({action:'get-reading-lists'});
            return Object.fromEntries(lists.filter(list => ${JSON.stringify([ordinary.id, smart.id])}.includes(list.id))
                .map(({id,visibility,opds}) => [id,{visibility,opds}]));
        `);
        const originalPublication = await publicationSettings();
        assert.equal(originalPublication[ordinary.id].visibility, 'private');
        assert.equal(originalPublication[smart.id].visibility, 'opds');
        assert.equal(originalPublication[smart.id].opds.pinned, true);
        assert.deepEqual(await pinnedOrder(), [], 'Public OPDS shelves do not start pinned in Overview');
        const myBooks = page.getByRole('link', {name: 'Мои книги', exact: true});
        const overview = page.getByRole('link', {name: 'Обзор', exact: true});
        const panel = page.locator('.library-dialog-card[data-dialog-kind="reading-lists"]');
        const manage = page.locator('.books-heading').getByRole('button', {name: 'Управление полками', exact: true});
        const closePanel = async() => {
            await panel.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
            await panel.waitFor({state: 'hidden'});
        };
        const pinShelf = item => panel.getByRole('checkbox', {name: `Закрепить в Обзоре: ${item.name}`, exact: true});
        const changePins = async(action, expected) => {
            const writes = pinWrites.length;
            await action();
            for (let i = 0; i < 100 && writes === pinWrites.length; i++) await pause(30);
            assert.equal(pinWrites.length, writes + 1, 'A single pin action must reach the server');
            assert.equal(pinWrites.at(-1).error, undefined, 'The pin change must be accepted');
            assert.deepEqual(await pinnedOrder(), expected.map(shelf => shelf.id));
        };
        await page.setViewportSize({width: 1440, height: 1000});
        await myBooks.click();
        await manage.click();
        await pinShelf(ordinary).waitFor();
        const firstOrder = [];
        for (const shelf of [ordinary, smart]) {
            assert.equal(await pinShelf(shelf).getAttribute('aria-checked'), 'false');
            firstOrder.push(shelf);
            await changePins(() => pinShelf(shelf).click(), firstOrder);
        }
        await panel.getByText('Порядок полок в Обзоре', {exact: true}).waitFor();
        await changePins(() => panel.getByRole('button', {name: `Выше: ${smart.name}`, exact: true}).click(), [smart, ordinary]);
        await closePanel();
        await overview.click();
        const shelves = page.locator('section[aria-labelledby^="shelf-pinned-"]');
        const assertPinnedShelves = async expected => {
            for (const shelf of expected) await page.getByRole('heading', {name: shelf.name, exact: true}).waitFor();
            await page.waitForFunction(ids => JSON.stringify(Array.from(document.querySelectorAll('section[aria-labelledby^="shelf-pinned-"]'),
                section => section.getAttribute('aria-labelledby'))) === JSON.stringify(ids), expected.map(shelf => `shelf-pinned-${shelf.id}`));
            assert.deepEqual(await shelves.locator('h2').allTextContents(), expected.map(shelf => shelf.name));
            assert.deepEqual(await pinnedOrder(), expected.map(shelf => shelf.id));
        };
        await assertPinnedShelves([smart, ordinary]);
        const manageOverview = page.locator('.overview-toolbar').getByRole('button', {name: 'Управление полками'});
        const layoutDialog = page.locator('[data-dialog-kind="overview-shelves"]');
        const layoutRow = name => layoutDialog.getByRole('listitem').filter({has: page.getByRole('checkbox', {name, exact: true})});
        const layoutNames = () => layoutDialog.locator('li label').allTextContents();
        await manageOverview.click();
        await layoutRow(ordinary.name).waitFor();
        const initialNames = await layoutNames();
        await layoutRow(ordinary.name).locator('[draggable="true"]').dragTo(layoutRow('Сейчас читаю'), {targetPosition:{x:20, y:4}});
        assert.equal((await layoutNames())[0], ordinary.name);
        assert(await layoutRow(ordinary.name).getByRole('checkbox').isChecked());
        await layoutDialog.getByRole('button', {name:'Отмена', exact:true}).click();
        await manageOverview.click();
        await layoutRow(ordinary.name).waitFor();
        assert.deepEqual(await layoutNames(), initialNames, 'Cancel discards the drop');
        const target = layoutRow(ordinary.name);
        await target.scrollIntoViewIfNeeded();
        const targetBox = await target.boundingBox();
        await layoutRow(smart.name).locator('[draggable="true"]').dragTo(target, {targetPosition:{x:20, y:targetBox.height - 4}});
        const reorderedNames = await layoutNames();
        assert(reorderedNames.indexOf(ordinary.name) < reorderedNames.indexOf(smart.name), 'Dropping below a shelf moves it down');
        await layoutDialog.getByRole('button', {name:'Сохранить', exact:true}).click();
        await layoutDialog.waitFor({state:'hidden'});
        assert.deepEqual(await shelves.locator('h2').allTextContents(), [ordinary.name, smart.name]);
        await manageOverview.click();
        await layoutRow(smart.name).waitFor();
        const savedNames = await layoutNames();
        assert(savedNames.indexOf(ordinary.name) < savedNames.indexOf(smart.name));
        await layoutRow(smart.name).getByRole('button', {name:`Выше: ${smart.name}`, exact:true}).press('Enter');
        await layoutDialog.getByRole('button', {name:'Сохранить', exact:true}).click();
        await layoutDialog.waitFor({state:'hidden'});
        await assertPinnedShelves([smart, ordinary]);
        await shelves.filter({has:page.getByRole('heading', {name: ordinary.name, exact: true})})
            .getByRole('button', {name: `Открыть карточку: ${indexedBooks[0].title}`, exact: true}).waitFor();
        await shelves.filter({has:page.getByRole('heading', {name: smart.name, exact: true})})
            .getByRole('button', {name: 'Открыть карточку: Я. Книга EPUB', exact: true}).waitFor();
        await page.reload();
        await assertPinnedShelves([smart, ordinary]);
        await screenshot('overview-pinned-shelves-dark-1440');
        const smartShelfLink = page.getByRole('link', {name: `Открыть полку «${smart.name}»`, exact: true});
        assert.equal(await smartShelfLink.getAttribute('href'), `#/my-books?list=${smart.id}`);
        await smartShelfLink.click();
        await page.getByRole('heading', {name: smart.name, exact: true}).waitFor();
        await page.locator('.books-grid').getByRole('button', {name: 'Открыть карточку: Я. Книга EPUB', exact: true}).waitFor();
        assert.equal(new URLSearchParams(new URL(page.url()).hash.split('?')[1]).get('list'), smart.id);
        await manage.click();
        assert.equal(await pinShelf(smart).getAttribute('aria-checked'), 'true');
        await changePins(() => pinShelf(smart).click(), [ordinary]);
        await closePanel();
        await overview.click();
        await assertPinnedShelves([ordinary]);
        assert.deepEqual(await publicationSettings(), originalPublication, 'Overview pinning never changes OPDS visibility or its root pin');

        const favoriteBooks = indexedBooks.slice(4,6);
        assert.equal(favoriteBooks.length, 2);
        const favoritesLoad = holdReply();
        const manyNewBooks = Array.from({length:101}, (_, i) => ({...favoriteBooks[0], _uid:`news-${i}`}));
        favoritesFixture = {books:manyNewBooks, reads:[], writes:[], hold:favoritesLoad, follows:[
            {id:'favorite-author',kind:'author',value:favoriteBooks[0].author,unread:2},
        ]};
        await myBooks.click();
        const favoritesTab = page.getByRole('link', {name:/^Новое у любимых/});
        const favoritesBadge = favoritesTab.getByTestId('favorite-books-count');
        await favoritesBadge.waitFor();
        const cappedBell = page.getByRole('button', {name:'Уведомления: непросмотренных — 101',exact:true});
        await page.setViewportSize({width:320,height:780});
        const badge = cappedBell.locator('.library-shell__news-count');
        assert.equal(await badge.innerText(), '99+');
        const badgeBox = await badge.boundingBox(), qrBox = await page.locator('.library-shell__header-actions .library-shell__app-mobile').boundingBox();
        assert(badgeBox.x + badgeBox.width <= qrBox.x - 3, 'Notification badge and QR button bounds: ' + JSON.stringify({badgeBox, qrBox}));
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1));
        await page.locator('.library-shell__header').screenshot({path:path.join(directory,'notifications-320.png')});
        favoritesFixture.books = favoriteBooks;
        await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')));
        await page.getByRole('button', {name:'Уведомления: непросмотренных — 2',exact:true}).waitFor();
        assert.equal((await favoritesBadge.innerText()).trim(), '2');
        assert(favoritesFixture.reads.some(({offset,limit,autoRefresh}) => offset === 0 && limit === 0 && autoRefresh),
            'The Favorites tab fetches the badge without requesting books');
        await page.setViewportSize({width:390,height:844});
        const newsBell = page.getByRole('button', {name:'Уведомления: непросмотренных — 2',exact:true});
        assert.equal(await newsBell.locator('.library-shell__news-count').innerText(), '2');
        await page.locator('.library-shell__header').screenshot({path:path.join(directory,'notifications-390.png')});
        await newsBell.click();
        const inbox = page.getByRole('dialog').filter({has:page.locator('.inbox')});
        await inbox.getByText('Отправить сообщение читателям',{exact:true}).click();
        await inbox.getByLabel('Получатель').selectOption('*');
        await inbox.getByLabel('Сообщение',{exact:true}).fill('Проверка уведомлений');
        await inbox.getByRole('button',{name:'Отправить',exact:true}).click();
        await inbox.getByText('Проверка уведомлений',{exact:true}).waitFor();
        await screenshot('notification-inbox-mobile');
        await inbox.getByRole('button',{name:'Сервер',exact:true}).click();
        assert.equal(await inbox.getByText('Проверка уведомлений',{exact:true}).count(),0);
        await inbox.getByRole('button',{name:'Личные',exact:true}).click();
        await inbox.getByRole('button',{name:'Отметить просмотренным: Сообщение администратора'}).click();
        await inbox.getByText('Проверка уведомлений',{exact:true}).waitFor({state:'hidden'});
        await inbox.getByRole('button',{name:/Новинки по подпискам/}).click();
        const favoriteNew = page.getByRole('region', {name: 'Новое у любимых', exact: true});
        await favoriteNew.waitFor();
        const favoriteResults = favoriteNew.locator('.favorite-books__results');
        const markSeen = favoriteNew.getByRole('button', {name:'Отметить показанные просмотренными',exact:true});
        await favoriteResults.getByRole('status', {name:'Загружаем книги',exact:true}).waitFor();
        assert(await markSeen.isDisabled());
        const favoriteBox = await favoriteResults.boundingBox(), markBox = await markSeen.boundingBox();
        (await favoritesLoad.wait())();
        for (const book of favoriteBooks)
            await favoriteNew.getByRole('button', {name: `Открыть карточку: ${book.title}`, exact: true}).waitFor();
        const newsTools = favoriteNew.getByRole('group', {name:'Действия с новинками'});
        for (const width of [320,390]) {
            await page.setViewportSize({width,height:844});
            const rows = await newsTools.getByRole('button').evaluateAll(buttons => buttons.map(button => {
                const icon = button.querySelector('.q-icon').getBoundingClientRect();
                const label = button.querySelector('.q-btn__content .block').getBoundingClientRect();
                return {iconX:icon.x, labelX:label.x, gap:label.left - icon.right,
                    centered:Math.abs((icon.top + icon.bottom - label.top - label.bottom) / 2)};
            }));
            assert.equal(rows.length, 3);
            assert(rows.every(row => Math.abs(row.iconX - rows[0].iconX) <= 1 && Math.abs(row.labelX - rows[0].labelX) <= 1 && row.gap >= 8 && row.centered <= 1), JSON.stringify(rows));
            await newsTools.screenshot({path:path.join(directory,`notification-actions-${width}.png`)});
        }
        await assertPosition(favoriteResults.locator('.book-tile').first(), favoriteBox);
        await assertPosition(markSeen, markBox);
        assert(favoritesFixture.reads.some(({offset,limit,autoRefresh}) => offset === 0 && limit === 40 && autoRefresh),
            'Favorites request a bounded page of books');
        await screenshot('favorites-new-dark-390');
        await markSeen.click();
        await favoritesBadge.waitFor({state:'hidden'});
        await page.getByRole('button', {name:'Уведомления',exact:true}).waitFor();
        await favoriteNew.getByRole('heading', {name: 'Новых книг пока нет', exact: true}).waitFor();
        await assertPosition(markSeen, markBox);
        assert.deepEqual(favoritesFixture.writes, [favoriteBooks.map(book => book._uid)]);
        favoritesFixture = null;
        await page.setViewportSize({width: 390, height: 844});

        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await page.locator('.current-book').waitFor();
        await page.waitForFunction(() => !document.querySelector('.overview-loading'));
        const discoveryBefore = actions.filter(action => action === 'get-discovery-shelves').length;
        await page.getByRole('link', {name: 'Профиль', exact: true}).click();
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await page.locator('.current-book').waitFor();
        assert.equal(actions.filter(action => action === 'get-discovery-shelves').length, discoveryBefore, 'Navigation reuses cached shelves');

        await page.getByRole('button', {name: 'Читать', exact: true}).click();
        await page.waitForURL(/#\/reader\?bookUid=/);
        assert.equal(await page.locator('body').getAttribute('data-catalog-appearance'), null, 'Reading appearance is independent');
        await page.goBack();
        await page.locator('.current-book').waitFor();
        await api(`await root.api.updateReaderProgress(${JSON.stringify(uids[2])}, {percent:.52,sectionId:'chapter'}); return true;`);
        await page.getByRole('button', {name: 'Обновить', exact: true}).click();
        await page.waitForFunction(() => document.querySelector('.current-book progress')?.value === .52);

        const hiddenTitle = await page.locator('.current-book__title').innerText();
        const hiddenUid = JSON.stringify(uids[2]);
        const bookmark = {title:'Вернуться к цитате', sectionId:'chapter', percent:.52, excerpt:'Цитата для экспорта', note:'Личная заметка'};
        await api(`return root.api.request({action:'add-reader-bookmark', bookUid:${hiddenUid}, bookmark:${JSON.stringify(bookmark)}});`);
        await page.getByRole('button', {name: 'Открыть список «Сейчас читаю»'}).click();
        const inProgress = page.getByRole('region', {name: 'Книги в чтении'});
        const removeReading = inProgress.getByRole('button', {name: 'Убрать из чтения: '+hiddenTitle, exact:true});
        await removeReading.waitFor();
        const beforeHide = await inProgress.getByRole('listitem').count();
        assert(beforeHide >= 2, 'The list includes books other than the one on the overview');
        await removeReading.click();
        await removeReading.waitFor({state:'detached'});
        assert.equal(await inProgress.getByRole('listitem').count(), beforeHide - 1);
        const nextReading = inProgress.getByRole('listitem').first();
        const nextTitle = await nextReading.locator('.reading-title').innerText();
        await nextReading.getByRole('button', {name:'Убрать из чтения: '+nextTitle, exact:true}).click();
        await inProgress.getByRole('button', {name:'Убрать из чтения: '+nextTitle, exact:true}).waitFor({state:'detached'});
        assert.equal(await inProgress.getByRole('listitem').count(), beforeHide - 2);
        await page.keyboard.press('Escape');
        await api(`const hidden = await root.api.request({action:'get-user-reading-library',options:{state:'hidden'}});
            const book = hidden.items.find(row => row.title === ${JSON.stringify(nextTitle)});
            return root.api.updateReaderProgress(book.bookUid,{hidden:false});`);
        await page.waitForFunction(title => document.querySelector('.current-book__title')?.textContent !== title, hiddenTitle);
        await page.reload();
        await page.locator('.current-book__title').waitFor();
        assert.notEqual(await page.locator('.current-book__title').innerText(), hiddenTitle);
        const hidden = await api(`return root.api.request({action:'get-reader-state', bookUid:${hiddenUid}});`);
        assert.equal(hidden.progress.hidden, true);
        assert(hidden.bookmarks.some(item => item.title === bookmark.title));
        await page.getByRole('link', {name:'Мои книги', exact:true}).click();
        const historyTabs = page.locator('.books-tabs');
        const history = page.locator('.books-results');
        await page.setViewportSize({width:1100,height:730});
        testDelivery = true;
        await historyTabs.waitFor();
        await page.reload();
        const tile = history.locator('.book-tile').filter({has:page.getByRole('button',{name:'Открыть карточку: '+hiddenTitle,exact:true})});
        const quick = page.getByRole('menu',{name:'Быстрые действия',exact:true});
        const menuScreenshot = async name => {
            await page.waitForFunction(() => {
                const menu = document.querySelector('.q-menu [aria-label="Быстрые действия"]')?.closest('.q-menu');
                return menu && getComputedStyle(menu).opacity === '1' && !menu.getAnimations().length;
            });
            await screenshot(name);
        };
        const menuAction = name => quick.getByRole('menuitem',{name,exact:true});
        const openQuick = () => tile.getByRole('button',{name:'Быстрые действия',exact:true}).click();
        const selectTab = label => historyTabs.getByRole('button',{name:new RegExp('^'+label)}).click();
        await selectTab('Скрытые');
        await openQuick();
        await menuAction('Вернуть в историю').click();
        await tile.waitFor({state:'detached'});
        await selectTab('Читаю');
        await tile.waitFor();
        await screenshot('my-books-reading');
        const otherTile = history.locator('.book-tile').filter({hasNot:page.getByRole('button',{name:'Открыть карточку: '+hiddenTitle,exact:true})}).first();
        const otherTitle = await otherTile.locator('.book-tile__title').innerText();
        const otherUid = indexedBooks.find(book => book.title === otherTitle)._uid;
        await otherTile.getByRole('button',{name:'Читать',exact:true}).click();
        await page.waitForURL(url => url.hash.startsWith('#/reader?') && new URLSearchParams(url.hash.split('?')[1]).get('bookUid') === otherUid);
        await page.goBack();
        await tile.waitFor();
        await openQuick();
        await menuAction('Убрать из чтения').click();
        await tile.waitFor({state:'detached'});
        await page.reload();
        await selectTab('Все');
        await history.getByRole('button', {name:/^Открыть карточку:/}).first().waitFor();
        assert.equal(await tile.count(),0);
        await selectTab('Скрытые');
        const toolbar = tile.getByRole('group');
        await toolbar.waitFor();
        assert.deepEqual(await toolbar.getByRole('button').evaluateAll(nodes=>nodes.map(n=>n.getAttribute('aria-label'))),
            ['Отправить книгу','Читать','Быстрые действия']);
        await screenshot('my-books-hidden');
        for (const width of [320,390]) {
            await page.setViewportSize({width,height:800});
            const positions = await toolbar.getByRole('button').evaluateAll(nodes=>nodes.map(n=>n.getBoundingClientRect().toJSON()));
            assert(positions.every((p,i)=>p.width>=30 && p.y===positions[0].y && p.right<=width && (!i||p.x>=positions[i-1].right)));
        }
        await screenshot('my-books-actions-mobile');
        await toolbar.getByRole('button',{name:'Отправить книгу'}).click();
        const sendMenu = page.getByRole('menu',{name:'Отправить книгу',exact:true});
        await sendMenu.getByRole('menuitem',{name:'Отправить в Telegram'}).waitFor();
        await sendMenu.getByRole('menuitem',{name:'Отправить по Email'}).click();
        await page.getByText('Книга отправлена на email',{exact:true}).waitFor();
        assert.equal(deliveries.at(-1).action,'send-book-email'); assert.equal(deliveries.at(-1).bookUid,uids[2]);
        await page.getByText('Книга отправлена на email',{exact:true}).waitFor({state:'hidden'});
        await page.setViewportSize({width:1100,height:730});
        await openQuick();
        await menuAction('Удалить из истории').waitFor();
        await menuAction('Экспорт цитат').waitFor();
        await menuScreenshot('my-books-quick-menu');
        await menuAction('Открыть карточку').click();
        await dialog.getByRole('button',{name:'Быстрые действия'}).click();
        await menuAction('Вернуть в историю').waitFor();
        await menuScreenshot('my-books-card-menu');
        await menuAction('Экспорт цитат').click();
        await menuScreenshot('my-books-quote-formats');
        const [quotes] = await Promise.all([page.waitForEvent('download'), quick.getByTestId('quote-export-md').click()]);
        const markdown = await fs.readFile(await quotes.path(), 'utf8');
        assert(markdown.includes('> ' + bookmark.excerpt) && markdown.includes(bookmark.note));
        await quick.waitFor({state:'hidden'});
        await dialog.getByRole('button',{name:'Быстрые действия'}).click();
        await menuAction('Вернуть в историю').click();
        await tile.waitFor({state:'detached'});
        await selectTab('Читаю');
        await tile.waitFor();
        const restored = await api(`return root.api.request({action:'get-reader-state', bookUid:${hiddenUid}});`);
        assert.equal(restored.progress.percent,.52);
        assert.equal(restored.progress.sectionId,'chapter');
        assert(restored.bookmarks.some(item => item.title === bookmark.title));
        await openQuick();
        await menuAction('Убрать из чтения').click();
        await tile.waitFor({state:'detached'});
        await selectTab('Скрытые');
        await openQuick();
        await menuAction('Удалить из истории').click();
        const confirmDelete = page.getByRole('button', {name:'Удалить', exact:true});
        await confirmDelete.waitFor();
        await screenshot('my-books-forget-confirm');
        await page.getByRole('button', {name:'Отмена', exact:true}).click();
        const cancelled = await api(`return root.api.request({action:'get-reader-state', bookUid:${hiddenUid}});`);
        assert.equal(cancelled.progress.hidden,true);
        assert(cancelled.bookmarks.some(item => item.title === bookmark.title));
        await page.evaluate(({uid,progress}) => {
            const key = 'inpx.reader.progress.v1';
            const saved = JSON.parse(localStorage.getItem(key) || '{}');
            saved.byUser ||= {};
            saved.byUser.admin = {...saved.byUser.admin, [uid]:progress};
            saved.byUser['history-test-reader'] = {[uid]:{percent:.14}};
            localStorage.setItem(key,JSON.stringify(saved));
        }, {uid:uids[2],progress:cancelled.progress});
        await openQuick();
        await menuAction('Удалить из истории').click();
        await confirmDelete.click();
        await tile.waitFor({state:'detached'});
        await page.reload();
        await historyTabs.getByRole('button', {name:/^Скрытые/}).click();
        await history.getByText('Здесь появятся книги, которые вы убрали из чтения.').waitFor();
        const forgotten = await api(`return root.api.request({action:'get-reader-state', bookUid:${hiddenUid}});`);
        assert.equal(forgotten.progress.percent,0);
        assert.deepEqual(forgotten.bookmarks,[]);
        const cached = await page.evaluate(() => JSON.parse(localStorage.getItem('inpx.reader.progress.v1')).byUser);
        assert.equal(cached.admin[uids[2]],undefined);
        assert.equal(cached['history-test-reader'][uids[2]].percent,.14);
        await api(`return root.api.updateReaderProgress(${hiddenUid},{percent:.52,sectionId:'chapter'});`);
        await page.setViewportSize({width:390,height:844});
        await page.getByRole('link', {name:'Обзор', exact:true}).click();
        await page.getByRole('button', {name: 'Обновить', exact:true}).click();
        await page.waitForFunction(() => document.querySelector('.current-book progress')?.value === .52);

        readingFailure = 'temporary_offline';
        await page.getByRole('button', {name: 'Обновить', exact: true}).click();
        const notice = page.locator('.library-notice-card');
        await notice.getByRole('heading', {name: 'Не удалось обновить историю', exact: true}).waitFor();
        assert(!(await notice.innerText()).includes('temporary_offline'));
        assert.equal(await page.locator('.current-book').count(), 1, 'Retryable failures retain history');
        await notice.scrollIntoViewIfNeeded();
        await screenshot('history-error-dark-390');
        readingFailure = '';
        await notice.getByRole('button', {name: 'Повторить', exact: true}).click();
        await notice.waitFor({state: 'hidden'});
        readingFailure = 'need_profile_login';
        await page.getByRole('button', {name: 'Обновить', exact: true}).click();
        await notice.getByRole('button', {name: 'Войти в профиль', exact: true}).waitFor();
        assert(!(await notice.innerText()).includes('need_profile_login'));
        assert.equal(await notice.getByRole('button', {name: 'Повторить', exact: true}).count(), 0);
        assert.equal(await page.locator('.current-book').count(), 0, 'Expired credentials cannot leave private history visible');
        assert(await page.locator('.overview-shelves .book-shelf').count() > 0, 'Discovery remains available');
        await notice.scrollIntoViewIfNeeded();
        await screenshot('history-login-dark-390');
        await page.getByRole('link', {name: 'Мои книги', exact: true}).click();
        await notice.getByRole('button', {name: 'Войти в профиль', exact: true}).waitFor();
        assert.equal(await page.locator('.books-grid .book-tile').count(), 0, 'My books respects expired history access');
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await notice.getByRole('button', {name: 'Войти в профиль', exact: true}).waitFor();
        await notice.getByRole('button', {name: 'Войти в профиль', exact: true}).click();
        await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('admin');
        await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('appearance-local-test');
        readingFailure = '';
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await page.locator('.current-book').waitFor();
        await notice.waitFor({state: 'hidden'});

        await page.getByRole('link', {name: 'Каталог', exact: true}).click();
        await page.locator('.library-result-card').first().waitFor();
        const catalogBeforePreview = page.url();
        await assertCatalogBottomGap(page);
        await page.locator('.library-result-card__cover').first().click();
        await page.locator('.library-book-actions').waitFor();
        assert.equal(page.url(), catalogBeforePreview, 'Catalog cover previews preserve the active search URL');
        await page.locator('.library-dialog-card[data-dialog-kind="book"]').getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await page.locator('.library-result-card').first().waitFor();
        assert.equal(await page.getByRole('group',{name:'Библиотеки',exact:true}).count(),0,'A single library needs no source selector');
        assert.equal(await page.locator('.search-scroll > .separator:visible').count(), 0, 'Pagination has no extra separator');
        assert(await page.locator('.catalog-search-panel__section').evaluate(node => node.classList.contains('q-field--outlined')), 'Catalog section has a visible outline');
        await page.locator('.catalog-search-panel__section').click();
        await page.getByRole('option', {name: 'Все книги', exact: true}).click();
        await page.waitForFunction(() => document.title.startsWith('Все книги:'));
        assert.equal(await page.locator('link[rel="icon"]').getAttribute('href'), 'favicon.ico?v=catalog-icon-5');
        await page.goBack(); await page.locator('.current-book').waitFor();
        assert.equal(await page.title(), 'Обзор · INPX Web');
        await page.goForward(); await page.locator('.library-result-card').first().waitFor();
        await page.waitForFunction(() => document.title.startsWith('Все книги:'));
        for (const width of [3415, 1440, 900, 760, 640, 600, 514, 390, 320]) {
            await page.setViewportSize({width, height: 600}); await pause(150);
            const bounds = await page.evaluate(() => {
                const bar = document.querySelector('.result-bar'), rect = bar.getBoundingClientRect();
                const controls = Array.from(bar.querySelectorAll('.library-pagination, .text-bold')).map(node => node.getBoundingClientRect());
                const bulk = document.querySelector('.bulk-read-toolbar').getBoundingClientRect();
                const paginator = bar.querySelector('.library-pagination');
                const [arrows, jump] = Array.from(paginator.children, node => node.getBoundingClientRect());
                const mode = document.querySelector('.catalog-text-field__mode');
                const text = mode.querySelector('.q-field__native').getBoundingClientRect(), arrow = mode.querySelector('.q-select__dropdown-icon').getBoundingClientRect();
                return {bottom: rect.bottom, controlsBottom: Math.max(...controls.map(node => node.bottom)), bulkTop: bulk.top,
                    modeCenter: text.y + text.height / 2, arrowCenter: arrow.y + arrow.height / 2, width: innerWidth, scroll: document.documentElement.scrollWidth,
                    paginationSingleRow: Math.abs((arrows.top + arrows.bottom) - (jump.top + jump.bottom)) <= 2 && jump.right <= rect.right};
            });
            assert(bounds.controlsBottom <= bounds.bottom + 1 && bounds.bulkTop >= bounds.bottom - 1, 'Catalog bars overlap: ' + JSON.stringify(bounds));
            assert(Math.abs(bounds.modeCenter - bounds.arrowCenter) < 2, 'Matching mode and arrow must align: ' + JSON.stringify(bounds));
            assert(bounds.scroll <= width + 1, 'Catalog must fit the viewport');
            if (width <= 599) assert(bounds.paginationSingleRow, `Pagination fits on one row at ${width}px`);
            await screenshot(`pagination-${width}`);
        }
        await page.setViewportSize({width: 390, height: 844});
        const paginator = page.getByRole('navigation', {name: 'Страницы каталога', exact: true}).first();
        await paginator.getByRole('button', {name: 'Следующая страница', exact: true}).click();
        await page.waitForURL(/page=2/);
        await paginator.getByRole('textbox', {name: 'Номер страницы', exact: true}).fill('1');
        await paginator.getByRole('button', {name: 'Перейти на страницу', exact: true}).click();
        await page.waitForURL(url => !url.hash.includes('page=2'));
        await page.getByRole('combobox', {name: 'Название книги', exact: true}).fill('Ася');
        await page.waitForURL(/title=/);
        await page.locator('.catalog-text-field__mode').first().click();
        await page.getByRole('option', {name: 'Точно', exact: true}).click();
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('title') === '=Ася');
        await page.locator('.catalog-text-field__mode').first().click();
        await page.getByRole('option', {name: 'Содержит', exact: true}).click();
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('title') === '*Ася');
        await page.getByRole('button', {name: /Автор и серия/}).click();
        await page.getByRole('combobox', {name: 'Автор', exact: true}).fill('Иван');
        await page.waitForURL(/author=/);
        await page.getByRole('button', {name: /^Фильтры/}).click();
        await page.getByRole('textbox', {name: 'Число голосов', exact: true}).fill('10..100');
        await page.getByRole('button', {name: 'Отмена', exact: true}).click();
        assert(!page.url().includes('ratingCount'), 'Cancel preserves the active query');
        await page.getByRole('button', {name: /^Фильтры/}).click();
        assert.equal(await page.getByRole('textbox', {name: 'Число голосов', exact: true}).inputValue(), '', 'Canceled filter draft is discarded');
        await page.getByRole('textbox', {name: 'Число голосов', exact: true}).fill('0..100');
        await page.getByRole('button', {name: 'Применить', exact: true}).click();
        await page.waitForURL(/ratingCount=/);
        await page.locator('.catalog-search-panel__chips .q-chip').filter({hasText: 'Число голосов'}).locator('.q-chip__icon--remove').click();
        await page.waitForURL(url => !url.hash.includes('ratingCount'));
        await page.locator('.library-result-card').first().waitFor();
        assert((await page.locator('.library-result-card').first().boundingBox()).height < 320, 'Mobile result is a compact book row');
        await assertCatalogBottomGap(page);
        for (const width of [320, 390]) {
            await page.setViewportSize({width, height: 844});
            const label = page.locator('.catalog-text-field__input .q-field__label').first();
            assert(await label.evaluate(node => node.scrollWidth <= node.clientWidth + 1), `The filled title label fits at ${width}px`);
            await page.getByRole('button', {name: 'Сохранить поиск', exact: true}).waitFor();
        }
        await screenshot('catalog-dark-390');
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await page.getByRole('link', {name: 'Каталог', exact: true}).click();
        assert.equal(await page.getByRole('combobox', {name: 'Название книги', exact: true}).inputValue(), 'Ася', 'Catalog navigation preserves the query');
        assert.equal(await page.getByRole('combobox', {name: 'Автор', exact: true}).inputValue(), 'Иван');
        await page.goto(base + '/#/books?ext=epub');
        const epubCard = page.locator('.library-result-card').filter({hasText: 'Я. Книга EPUB'});
        await epubCard.waitFor();
        await epubCard.getByRole('button', {name: 'Открыть карточку: Я. Книга EPUB', exact: true}).click();
        await page.locator('.library-book-actions').waitFor();
        const formats = page.locator('.book-actions-formats');
        await formats.click(); await page.getByRole('option', {name: 'FB2', exact: true}).click();
        const fb2Href = await page.locator('.book-actions-download').getAttribute('href');
        const download = await page.request.get(new URL(fb2Href, base).href);
        assert.equal(download.status(), 200);
        assert((await download.text()).includes('Текст второй главы'), 'FB2 download contains the original EPUB text');
        assert((download.headers()['content-disposition'] || '').includes('.fb2'), 'Converted download has the FB2 extension');
        await page.locator('.library-book-actions').getByRole('button', {name: 'Читать', exact: true}).click();
        await page.waitForURL(/#\/reader\?bookUid=/);
        const readerUrl = page.url();
        await page.locator('.reader-body').getByText(/Текст второй главы/).first().waitFor();
        await page.waitForFunction(() => !document.querySelector('.reader-loading,.reader-reflow-indicator,.reader-error'));
        await page.reload();
        await page.locator('.reader-body').getByText(/Текст второй главы/).first().waitFor();
        await page.waitForFunction(() => !document.querySelector('.reader-loading,.reader-reflow-indicator,.reader-error'));
        await page.waitForFunction(() => {const cover = document.querySelector('.reader-cover'); return cover?.complete && cover.naturalWidth > 0;});
        assert.equal(page.url(), readerUrl, 'Converted EPUB retains its original UID when reopening');
        await screenshot('epub-reader-dark-390');
        await page.goBack(); await epubCard.waitFor();
        for (const [section, ready] of [['author', '.author-group'], ['series', '.series-group'], ['title', '.library-result-card'], ['extended', '.library-result-card'], ['for-you', '.discovery-shelf'], ['newest', '.discovery-shelf'], ['popular', '.discovery-shelf'], ['bestsellers', '.library-result-card']]) {
            await page.setViewportSize({width: 1440, height: 1000});
            await page.goto(base + '/#/' + section + '?lang=ru');
            await page.locator(ready).first().waitFor();
            if (section === 'author' || section === 'series') {
                const expand = page.getByRole('button', {name: new RegExp(section === 'author' ? '^Развернуть автора:' : '^Развернуть серию:')}).first();
                if (await expand.count()) await expand.click();
                await page.locator('.library-result-card').first().waitFor();
            }
            await screenshot(`section-${section}-1440`);
            await page.setViewportSize({width: 390, height: 844});
            await pause(150);
            assert.equal(await page.locator('.page-scroller-control:visible').count(), 0, 'Legacy paginator must not leak into shelves pages');
            assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), section + ' overflows the phone');
            await screenshot(`section-${section}-390`);
        }
        await page.getByRole('button', {name: 'Настройки библиотеки', exact: true}).click();
        await page.locator('.library-dialog-card[data-dialog-kind="settings"]').waitFor();
        const settingsCard = page.locator('.library-dialog-card[data-dialog-kind="settings"]');
        assert(await settingsCard.locator('.settings-group > summary').evaluateAll(rows => rows.every(row =>
            row.getBoundingClientRect().right <= row.parentElement.getBoundingClientRect().right)));
        await settingsCard.screenshot({path:path.join(directory,'settings-sections-mobile.png')});
        const shelfSettings = settingsCard.locator('details').filter({has:page.locator('summary').filter({hasText:'Полки и витрины'})});
        assert.equal(await shelfSettings.evaluate(node => node.open), false);
        await shelfSettings.locator('summary').focus();
        await page.keyboard.press('Enter');
        await shelfSettings.getByRole('checkbox',{name:'Новинки',exact:true}).waitFor();
        await settingsCard.screenshot({path:path.join(directory,'settings-mobile.png')});
        const settingsBounds = await page.locator('.library-dialog-card[data-dialog-kind="settings"]').evaluate(node => ({width: node.clientWidth, scroll: node.scrollWidth, height: node.getBoundingClientRect().height}));
        assert(settingsBounds.scroll <= settingsBounds.width + 1 && settingsBounds.height <= 844 - 24, 'Settings must fit a phone');
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await page.getByRole('link', {name: 'Профиль', exact: true}).click();
        await page.locator('.profile-card').waitFor();
        await page.locator('.profile-bottom .profile-logout').click();
        await page.waitForLoadState('domcontentloaded');
        await page.getByRole('link', {name: 'Обзор', exact: true}).waitFor();
        await page.getByRole('link', {name: 'Обзор', exact: true}).click();
        await page.locator('.overview-welcome').waitFor();
        assert.equal(await page.locator('.current-book').count(), 0, 'Logout clears private reading history');
        assert.equal(await page.locator('.library-shell__header-actions [aria-label^="Уведомления"]').count(), 0, 'Guests do not see profile notifications');
        assert.equal(await recommendations.count(), 0, 'Logout clears private recommendations');
        assert.equal(await shelves.count(), 0, 'Logout clears pinned private shelves');
        await page.reload(); await page.locator('.overview-welcome').waitFor();
        assert.equal(await page.locator('.library-shell--active').count(), 1, 'The library still uses the new shell after reloading');
        // This context checks the saved appearance across an explicit reload.
        // A first-time service worker claim can reload the document concurrently.
        const fresh = await browser.newPage({viewport: {width: 390, height: 844}, serviceWorkers:'block'});
        await fresh.addInitScript(() => {
            if (!localStorage.getItem('vuex'))
                localStorage.setItem('vuex', JSON.stringify({settings: {catalogAppearance: 'classic'}}));
        });
        await fresh.goto(base + '/#/');
        await fresh.waitForURL('**/#/overview');
        await fresh.getByRole('navigation', {name: 'Разделы библиотеки'}).waitFor();
        await fresh.reload(); await fresh.locator('.library-shell--active').waitFor();
        assert.equal(await fresh.locator('.appearance-hint').count(), 0);
        await fresh.close();
        await assertPersonalization(browser, base);
        assert.deepEqual(errors, []);
        await fs.writeJson(path.join(directory, 'result.json'), {base, artifacts, errors, actions}, {spaces: 2});
        console.log(`Library appearance: shelves, saved settings, mobile/tablet/desktop, light/dark, reading progress, catalog query, pinned shelves, favorites and logout passed. Artifacts: ${directory}`);
    } catch (error) {
        if (browser) {const pages = browser.contexts().flatMap(context => context.pages()); if (pages[0]) {await pages[0].screenshot({path: path.join(directory, 'failure.png')}).catch(() => {}); await fs.writeFile(path.join(directory, 'failure.html'), await pages[0].content());}}
        console.error(output); throw error;
    } finally {if (browser) await browser.close(); if (child) child.kill();}
})().catch(error => {console.error(error); process.exitCode = 1;});
module.exports = {fixture, archive, assertCoverRecovery, assertPersonalization};
