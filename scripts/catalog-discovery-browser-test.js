const assert = require('assert/strict');
const fs = require('fs-extra');
const os = require('os');
const path = require('path');
const {spawn} = require('child_process');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const {unusedPort} = require('./binary-smoke-test');
const {archive} = require('./library-appearance-browser-test');
const {withBrowser} = require('./profile-sessions-integration-test');
const pause = ms => new Promise(resolve => setTimeout(resolve, ms));

async function openIllustration(page, gallery, number, keyboard = false) {
    const thumbnail = gallery.getByRole('button', {name: `Открыть иллюстрацию ${number}`, exact: true});
    const source = await thumbnail.locator('img').getAttribute('src');
    if (keyboard) await thumbnail.press('Enter');
    else await thumbnail.click();

    const label = `Иллюстрация ${number}`;
    const viewer = page.getByRole('dialog', {name: label, exact: true});
    const image = viewer.getByRole('img', {name: label, exact: true});
    await image.waitFor();
    assert.equal(await image.getAttribute('src'), source, 'The viewer opens the selected illustration');
    assert(await image.evaluate(async node => {
        await node.decode();
        const bounds = node.getBoundingClientRect();
        return node.naturalWidth > 0 && getComputedStyle(node).objectFit === 'contain'
            && bounds.left >= 0 && bounds.right <= innerWidth + 1 && bounds.height < innerHeight;
    }), 'The full illustration fits the viewport');
    return {viewer, thumbnail};
}

async function checkMobileCatalogFilters(browser, base) {
    const viewport = {width: 360, height: 600};
    const page = await browser.newPage({viewport, isMobile: true, hasTouch: true});
    page.setDefaultTimeout(10000);
    try {
        await page.goto(base + '/#/books');
        await page.getByRole('button', {name: /^Фильтры/}).tap();
        const card = page.locator('.catalog-filters-dialog');
        const body = card.locator('.catalog-filters-dialog__body');
        const apply = card.getByRole('button', {name: 'Применить', exact: true});
        await page.waitForFunction(() => {
            const dialog = document.querySelector('.catalog-filters-dialog')?.parentElement;
            return dialog && !dialog.classList.contains('q-dialog__inner--animating') && dialog.getAnimations().length === 0;
        });
        const cardBox = await card.boundingBox();
        assert(cardBox.y >= 0 && cardBox.y + cardBox.height <= viewport.height + 1, 'Portrait filters must fit the viewport');

        const bodyBox = await body.boundingBox();
        const x = Math.round(bodyBox.x + bodyBox.width / 2);
        const swipeStart = bodyBox.y + bodyBox.height - 24;
        const swipeEnd = bodyBox.y + 24;
        const touch = await page.context().newCDPSession(page);
        for (let swipe = 0; swipe < 2; swipe++) {
            await touch.send('Input.dispatchTouchEvent', {type: 'touchStart', touchPoints: [{x, y: Math.round(swipeStart)}]});
            for (let step = 1; step <= 8; step++) {
                const y = Math.round(swipeStart + (swipeEnd - swipeStart) * step / 8);
                await touch.send('Input.dispatchTouchEvent', {type: 'touchMove', touchPoints: [{x, y}]});
            }
            await touch.send('Input.dispatchTouchEvent', {type: 'touchEnd', touchPoints: []});
        }
        await page.waitForFunction(() => {
            const body = document.querySelector('.catalog-filters-dialog__body');
            const lastField = body.querySelector('[role="checkbox"]');
            return body.scrollTop > 0 && lastField.getBoundingClientRect().bottom <= body.getBoundingClientRect().bottom;
        });
        assert.equal(await card.evaluate(element => element.scrollTop), 0, 'Only the filter fields should scroll');
        // Stop any residual momentum on a non-interactive target before the first control tap.
        await card.getByRole('heading', {name: 'Фильтры поиска'}).tap();
        await card.getByRole('checkbox', {name: 'Скрывать повторные издания'}).tap();
        await card.getByRole('checkbox', {name: 'Скрывать повторные издания', checked: true}).waitFor();
        await apply.tap();
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).has('hideCopies'));
    } finally {
        await page.close();
    }
}

async function checkCatalogLanguagePersistence(browser, base) {
    const context = await browser.newContext();
    const catalog = base + '/#/books';
    let page = await context.newPage();
    const filters = () => page.locator('.catalog-filters-dialog');
    const check = code => page.getByRole('checkbox', {name: code, exact: true});
    async function openLanguages(expected) {
        await page.getByRole('button', {name: /^Фильтры/}).click();
        await filters().getByLabel('Языки', {exact: true}).click();
        for (const code of ['RU', 'EN', 'EL']) {
            await check(code).waitFor();
            assert.equal(await check(code).isChecked(), expected.includes(code), code + ' at ' + page.url());
        }
    }
    async function finish(button) {
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await filters().getByRole('button', {name: button, exact: true}).click();
        await filters().waitFor({state: 'hidden'});
    }
    try {
        await page.goto(catalog);
        await openLanguages([]);
        await check('RU').click();
        await finish('Применить');
        await page.locator('.catalog-search-panel__chips').getByText('Язык: ru', {exact: true}).waitFor();
        await page.reload();
        await openLanguages(['RU']);
        await check('EN').click();
        await finish('Отмена');

        await page.close();
        page = await context.newPage();
        await page.goto(catalog);
        await openLanguages(['RU']);
        await check('EN').click();
        await finish('Применить');

        // Opening someone else's link and applying another filter is a temporary language override.
        await page.goto(catalog + '?lang=el');
        await openLanguages(['EL']);
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await filters().getByRole('checkbox', {name: 'Скрывать повторные издания'}).click();
        await filters().getByRole('button', {name: 'Применить', exact: true}).click();
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).has('hideCopies'));
        await page.goto(catalog + '?lang=');
        await openLanguages([]);
        await finish('Отмена');
        await page.goto(catalog);
        await openLanguages(['RU', 'EN']);
        await finish('Отмена');
        await page.getByRole('button', {name: 'Сбросить фильтры', exact: true}).click();
        await page.close();
        page = await context.newPage();
        await page.goto(catalog);
        await openLanguages([]);
    } finally {await context.close();}
}

async function checkRandomBook(page, base) {
    await page.goto(base + '/#/books?lang=el&ext=fb2&genre=prose');
    await page.locator('.library-shell__random-btn').click();
    const dialog = page.locator('[data-dialog-kind="random-book"]');
    const title = dialog.locator('.random-book__title');
    const choose = async(label, value) => {
        await dialog.locator('.q-select').filter({hasText: label}).click();
        await page.getByRole('option', {name: value, exact: true}).click();
    };
    assert.equal(await title.innerText(), 'Ελληνικό');
    await choose('Оценка', 'Только 5 ★');
    await dialog.getByText(/Подходящих книг не найдено/).waitFor();
    await choose('Оценка', 'От 4 ★');
    await choose('Поступление', 'За 7 дней');
    await dialog.getByText(/Добавлена /).waitFor();
    assert.equal(await title.innerText(), 'Ελληνικό');
    await dialog.getByRole('button', {name:'Сбросить'}).click();
    await dialog.locator('.random-book__pool').filter({hasText:/\d{3}/}).waitFor();
    const previous = await title.innerText();
    await dialog.getByRole('button', {name:'Другую книгу'}).click();
    await page.waitForFunction(text => document.querySelector('.random-book__title')?.innerText !== text, previous);
    await page.setViewportSize({width:320,height:568});
    for (const selector of ['.dialog-body', '.dialog-footer']) {
        assert(await dialog.locator(selector).evaluate(node => node.scrollWidth <= node.clientWidth + 1));
    }
    await dialog.getByRole('button', {name:'Закрыть окно'}).click();
    assert.equal(new URLSearchParams(page.url().split('?').pop()).get('lang'), 'el');
}

async function checkSourceCounts(browser, base, directory) {
    const page = await browser.newPage({viewport:{width:360,height:720}});
    page.setDefaultTimeout(10000);
    try {
        const group = page.getByRole('group',{name:'Библиотеки',exact:true});
        const source = (name,pressed) => group.getByRole('button',{name,exact:true,pressed});
        const query = () => new URLSearchParams(new URL(page.url()).hash.split('?')[1]);
        await page.goto(base + '/#/books?title=*указателя&lang=ru&limit=10&page=2');
        await source('Все 240',true).waitFor();
        await source('Основная 200',false).waitFor();
        assert.equal(query().get('page'),'2');
        await source('Вторая 40',false).click();
        await page.locator('.result-bar').getByText('40 книг',{exact:true}).waitFor();
        await source('Вторая 40',true).waitFor();
        await source('Все 240',false).waitFor();
        await source('Основная 200',false).waitFor();
        assert.equal(query().get('sourceId'),'second');
        assert.equal(query().get('page'),'1');
        assert.equal(query().get('title'),'*указателя');
        assert.equal(query().get('lang'),'ru');
        assert(!query().has('includeSourceCounts'));
        assert(await group.evaluate(el => el.scrollWidth <= el.clientWidth + 1 && el.getBoundingClientRect().right <= innerWidth));
        await page.locator('.catalog-search-panel__chips').getByText('Библиотека: Вторая',{exact:true}).waitFor();
        await page.screenshot({path:path.join(directory,'catalog-sources-360.png')});

        // A zero-result source must still offer a way back to other matches.
        await page.goto(base + '/#/books?title=*Косточ&lang=ru&sourceId=second');
        await source('Вторая 0',true).waitFor();
        await source('Основная 1',false).waitFor();
        await source('Все 1',false).click();
        await page.locator('.result-bar').getByText('1 книга',{exact:true}).waitFor();
        await source('Все 1',true).waitFor();
        assert(!query().has('sourceId'));
        assert.equal(query().get('title'),'*Косточ');
    } finally {await page.close();}
}

const markThrough = number => `Отметить прочитанными по том ${number} включительно`;

async function checkSeriesProgress(page, base, screenshot) {
    // Reproduce #58 using saved progress, including a completed volume after a gap in another language.
    const continuations = [];
    await withBrowser(base, async request => {
        const {userId,profileAccessToken,error} = await request('login-user-profile',{login:'admin',password:'discovery-browser-test'});
        assert(userId,error);
        const profile = {userId,profileAccessToken};
        for (const [name,values,resumeVolume] of [
            ['Пять томов',[1,1,.59]], ['Рассказы',[null,null,1]], ['Проверка полок',[.59,.996]],
            ['Начат четвёртый',[null,null,null,.59],4], ['Закончен четвёртый',[null,null,null,1],5],
        ]) {
            const result = await request('catalog-entity',{...profile,options:{kind:'series',name}});
            assert(result.books,result.error);
            if (resumeVolume) continuations.push({name,uid:result.books[resumeVolume - 1]._uid, last:result.books.at(-1)});
            for (const [i,percent] of values.entries()) {
                if (percent === null) continue;
                const bookUid = result.books[i]._uid;
                const saved = await request('update-reader-progress',{...profile,bookUid,progress:{percent}});
                assert.equal(saved.progress?.percent,percent,saved.error);
            }
        }
        const reader = {name:'Читатель серии',login:'series-reader',password:'series-reader-test',
            genreFilter:{mode:'allow',genres:['prose'],child:false}};
        const created = await request('create-user-profile',{...profile,profile:reader});
        assert(created.user,created.error);
        const filter = await request('set-user-genre-filter',{...profile,targetUserId:created.user.id,genreFilter:reader.genreFilter});
        assert(!filter.error,filter.error);
        await withBrowser(base, async login => {
            const {userId,profileAccessToken} = await login('login-user-profile',reader);
            assert.equal(userId,created.user.id);
            const send = async(action,fields) => {
                const reply = await login(action,{userId,profileAccessToken,...fields});
                assert(!reply.error,reply.error);
                return reply;
            };
            const series = 'Проверка полок';
            const visible = await send('catalog-entity',{options:{kind:'series',name:series}});
            const uids = visible.books.map(row=>row._uid);
            assert.equal(uids.length,4,'The profile excludes a genre and the catalogue excludes a deleted book');
            assert.equal((await send('get-reader-state',{bookUid:uids[0]})).progress.percent,0);
            const marked = await send('mark-series-read',{series,read:true});
            assert.deepEqual(marked.bookUids.sort(),uids.sort());
            assert.equal((await send('mark-series-read',{series,read:true})).changedBooks,0);
            const {list} = await send('create-reading-list',{name:'Книги серии'});
            const added = await send('add-series-to-reading-list',{listId:list.id,series});
            assert.equal(added.addedBooks,4);
            assert.equal(added.list.readCount,4);
        });
    });
    const statuses = page.locator('.catalog-book-grid .book-tile__progress');
    const buttons = page.locator('.catalog-volume button');
    const actions = async() => (await buttons.allTextContents()).map(text => text.trim());
    await page.setViewportSize({width:1440,height:900});
    for (const {name,uid} of continuations) {
        await page.goto(base + '/#/series-details?name=' + encodeURIComponent(name));
        await page.getByRole('button',{name:'Продолжить серию',exact:true}).click();
        await page.waitForURL(url => url.hash.startsWith('#/reader?'));
        assert.equal(new URLSearchParams(new URL(page.url()).hash.split('?')[1]).get('bookUid'),uid,name);
    }
    // #58: finish volume four in the reader, then return to the library before autosave fires.
    const {uid, last} = continuations[0];
    await page.goto(base + '/#/reader?bookUid=' + encodeURIComponent(uid));
    const progress = page.locator('.reader-book-progress');
    await progress.filter({hasText:'59%'}).waitFor();
    await page.locator('.reader-scroll').evaluate(el => {el.scrollTop = el.scrollHeight;});
    await progress.filter({hasText:'100%'}).waitFor();
    await page.goto(base + '/#/my-books');
    const reading = page.locator('.books-results[aria-busy="false"] .book-tile');
    await reading.first().waitFor();
    const queued = await reading.filter({hasText:last.title}).allTextContents();
    await page.goto(base + '/#/author-details?name=' + encodeURIComponent('Автор теста'));
    await page.getByRole('button',{name:'Продолжить чтение',exact:true}).click();
    await page.waitForURL(url => url.hash.startsWith('#/reader?'));
    assert.deepEqual({uid:new URLSearchParams(new URL(page.url()).hash.split('?')[1]).get('bookUid'),queued:queued.length},
        {uid:last._uid,queued:1}, 'The author and the reading queue both continue with volume five');
    assert.match(queued[0],/0% прочитано/);
    await page.goto(base + '/#/series-details?name=' + encodeURIComponent('Пять томов'));
    await page.getByText('Прочитано 2 из 5',{exact:false}).waitFor();
    assert.deepEqual(await statuses.allTextContents(),['✓ Прочитано','✓ Прочитано','Прочитано 59%','Не начато','Не начато']);
    assert.deepEqual(await actions(),[3,4,5].map(markThrough));
    await screenshot('series-progress');
    const third = page.getByRole('button',{name:markThrough(3),exact:true});
    await third.click();
    await page.getByRole('button',{name:'Отмена',exact:true}).last().click();
    assert.equal(await statuses.nth(2).innerText(),'Прочитано 59%');
    await third.click();
    await page.getByRole('button',{name:'OK',exact:true}).last().click();
    await page.getByText('Прочитано 3 из 5',{exact:false}).waitFor();
    assert.equal(await statuses.nth(2).innerText(),'✓ Прочитано');
    assert.deepEqual(await actions(),[4,5].map(markThrough));
    await page.goto(base + '/#/my-books');
    await reading.first().waitFor();
    assert.equal(await reading.filter({hasText:'Часть 4'}).count(),0,'A batch mark must not queue the next book');
    await page.goto(base + '/#/series-details?name=' + encodeURIComponent('Пять томов'));
    await page.getByRole('button',{name:'Продолжить серию',exact:true}).click();
    await page.locator('.reader-toolbar').filter({hasText:'Часть 4'}).waitFor();
    await page.locator('.reader-toolbar').getByRole('button',{name:'Отметить прочитанной',exact:true}).click();
    await progress.filter({hasText:'100%'}).waitFor();
    await page.goto(base + '/#/my-books');
    await reading.filter({hasText:'Часть 5'}).waitFor();

    await page.goto(base + '/#/series-details?lang=en&name=' + encodeURIComponent('Рассказы'));
    await page.getByText('Прочитано 1 из 1',{exact:false}).waitFor();
    assert.deepEqual(await actions(),[markThrough(3)],'Volume two is unfinished outside this language filter');
    await buttons.click();
    await page.locator('.std-dialog-text:visible').filter({hasText:'за пределами текущей страницы и фильтров'}).waitFor();
    await page.getByRole('button',{name:'OK',exact:true}).last().click();
    await buttons.waitFor({state:'detached'});
    await page.goto(base + '/#/series-details?lang=ru&name=' + encodeURIComponent('Рассказы'));
    await page.getByText('Прочитано 2 из 2',{exact:false}).waitFor();
    assert.deepEqual(await actions(),[]);
    assert.equal(await page.getByRole('button',{name:'Отметить серию прочитанной',exact:true}).count(),0);

    await page.goto(base + '/#/series-details?name=' + encodeURIComponent('Проверка полок'));
    await page.getByText('Прочитано 0 из 5',{exact:false}).waitFor();
    await page.getByRole('button',{name:'Продолжить серию',exact:true}).waitFor();
    assert.equal(await statuses.nth(1).innerText(),'Прочитано 99%');
    const dialog = page.locator('.q-dialog [data-dialog-kind="book"]');
    const open = n => page.getByRole('button',{name:'Действия с книгой: Выпуск '+n,exact:true}).click();
    await open(2);
    await dialog.getByText('99% прочитано',{exact:true}).waitFor();
    await dialog.getByRole('button',{name:'Быстрые действия',exact:true}).click();
    await page.getByRole('menuitem',{name:'Отметить прочитанной',exact:true}).click();
    await dialog.getByText('100% прочитано',{exact:true}).waitFor();
    await dialog.getByText('прочитано 1 из 5',{exact:true}).waitFor();
    await page.keyboard.press('Escape');
    await dialog.waitFor({state:'hidden'});
    await page.getByText('Прочитано 1 из 5',{exact:false}).waitFor();
    assert.equal(await statuses.nth(1).innerText(),'✓ Прочитано');
    await open(4);
    await dialog.getByRole('button',{name:'Следующая в серии'}).click();
    await page.locator('.catalog-book-details').waitFor();
    await page.waitForFunction(()=>document.title.startsWith('Выпуск 5'));
    await page.getByText('Прочитано 1 из 5',{exact:false}).waitFor();
    assert.equal(await page.locator('.catalog-series-progress__next').count(),0);
}

async function fixture(directory) {
    await fs.ensureDir(directory);
    const entries = [
        ['Толстой Лев', 'Косточка', 'Рассказы', 1, 'ru'], ['Толстой Лев', 'После бала', 'Рассказы', 2, 'ru'],
        ['Тургенев Иван', 'Ася', '', 0, 'ru'],
        ['Толстой Лев', 'Childhood', 'Рассказы', 3, 'en'],
        ['Туман Автор', 'Туман над рекой', 'Туман серия', 1, 'ru'],
        ['Alpha', 'Латинское имя автора', 'Alpha', 1, 'ru'],
        ['7 авторов', 'Числовое имя автора', '7 томов', 1, 'ru'],
        ['Δέλτα', 'Ελληνικό', 'Δέλτα', 1, 'el'],
        ...Array.from({length:5}, (_, i) => ['Автор цикла', `Часть ${i + 1}`, 'Пять томов', i + 1, 'ru']),
        ...['Начат четвёртый','Закончен четвёртый'].flatMap(series =>
            Array.from({length:5}, (_, i) => ['Автор теста', `${series} — том ${i + 1}`, series, i + 1, 'ru'])),
        ...Array.from({length:6}, (_, i) => ['Автор цикла', `Выпуск ${i + 1}`, 'Проверка полок', i + 1, 'ru', i === 3 ? 'det:' : 'prose:', i === 5 ? '1' : '0']),
        ...Array.from({length: 240}, (_, i) => [`Корнеев Автор${String(i).padStart(4, '0')}`, `Книга указателя ${i}`, `Коллекция ${i}`, 1, 'ru']),
    ];
    const rows = [], files = [], date = new Date().toISOString().slice(0, 10);
    for (const [index, [author, title, series, number, lang, genre = 'prose:', deleted = '0']] of entries.entries()) {
        // Distinct tiny PNG payloads exercise the real preview cap without a large fixture.
        const images = index === 0 ? Array.from({length:20}, (_, id) => ({id:'illustration-' + id, data:Buffer.concat([
            Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aZcQAAAAASUVORK5CYII=', 'base64'), Buffer.from([id]),
        ]).toString('base64')})) : [];
        const book = `<FictionBook xmlns="http://www.gribuser.ru/xml/fictionbook/2.0" xmlns:l="http://www.w3.org/1999/xlink"><description><title-info><author><first-name>${author}</first-name></author><book-title>${title}</book-title><annotation><p>Аннотация для браузерной проверки.</p></annotation><lang>${lang}</lang><sequence name="${series}" number="${number}"/></title-info></description><body><section><title><p>Глава первая</p></title><p>Текст книги для проверки.</p>${images.map(image => `<image l:href="#${image.id}"/>`).join('')}</section></body>${images.map(image => `<binary id="${image.id}" content-type="image/png">${image.data}</binary>`).join('')}</FictionBook>`;
        const content = series === 'Начат четвёртый' && number === 4
            ? book.replace('</section>', '<p>Текст книги для проверки.</p>'.repeat(120) + '</section>') : book;
        rows.push([author + ':', genre, title, series, String(number), String(index + 1), String(Buffer.byteLength(content)), String(index + 1), deleted, 'fb2', date, lang, '4', ''].join('\x04'));
        files.push([`${index + 1}.fb2`, content]);
    }
    // Put the last 40 of the 240 index titles in a separate real INPX.
    const librarySources = [];
    for (const [id,name,start,end] of [['main','Основная',0,-40],['second','Вторая',-40,rows.length]]) {
        const inpx = path.join(directory,id+'.inpx');
        await archive(inpx, [['collection.info',name+'\n'], ['version.info','20261107'], [id+'.inp',rows.slice(start,end).join('\n')+'\n']]);
        await archive(path.join(directory,id+'.zip'),files.slice(start,end));
        librarySources.push({id,name,inpx});
    }
    await fs.writeJson(path.join(directory, 'config.json'), {loggingEnabled: false, allowAnonymousAccess: true,
        librarySources, onlineReaderEnabled: true, discovery: {enabled: true}, telegramBotEnabled: false});
}

(async() => {
    const directory = process.env.INPX_ARTIFACT_DIR || await fs.mkdtemp(path.join(os.tmpdir(), 'inpx-discovery-browser-'));
    await fs.ensureDir(directory);
    let child, browser, output = '';
    try {
        const library = path.join(directory, 'library'); await fixture(library);
        const dataDir = path.join(directory, 'data'); await fs.copy(path.join(require('../build/dist-dir'), 'tmp/public'), path.join(dataDir, 'public'));
        assert(await fs.pathExists(path.join(dataDir,'public/index.html')), 'Build the production UI before copying browser fixtures');
        const port = await unusedPort(), base = `http://127.0.0.1:${port}`;
        child = spawn(process.execPath, [path.resolve('server'), `--data-dir=${dataDir}`, `--config=${library}/config.json`, `--lib-dir=${library}`, `--port=${port}`, '--host=127.0.0.1'],
            {windowsHide: true, stdio: ['ignore', 'pipe', 'pipe'], env: {...process.env, INPX_TTS_ENABLED: 'false', INPX_LIBRARY_SOURCES: '', LIBRARY_SOURCES: '',
                INPX_ADMIN_PASSWORD: 'discovery-browser-test', INPX_REQUIRE_AUTH: 'false', INPX_AUTH_MODE: 'local', INPX_ALLOW_ANONYMOUS_ACCESS: 'true', INPX_TELEGRAM_BOT_ENABLED: 'false', TELEGRAM_BOT_TOKEN: ''}});
        for (const stream of [child.stdout, child.stderr]) stream.on('data', data => {output = (output + data).slice(-16000);});
        let ready = false;
        for (let i = 0; i < 120; i++) {
            try {const response = await fetch(base + '/ready'); ready = response.ok && (await response.json()).ready;} catch { /* Booting. */ }
            if (ready || child.exitCode !== null) break; await pause(500);
        }
        assert(ready, output);
        assert(!await fs.pathExists(path.join(dataDir, 'db/catalog_lookup')), 'Startup must not build an unused suggestions index');
        browser = await chromium.launch({headless: true, executablePath: process.env.INPX_CHROMIUM_PATH || undefined});
        await checkSourceCounts(browser, base, directory);
        await checkMobileCatalogFilters(browser, base);
        await checkCatalogLanguagePersistence(browser, base);
        const page = await browser.newPage({viewport: {width: 1440, height: 1000}}), errors = [];
        page.setDefaultTimeout(15000); page.setDefaultNavigationTimeout(15000);
        let externalFixture = false;
        let cardGridFixture = false;
        const gridBooks = Array.from({length:6}, (_, index) => ({_uid:`card-grid-${index}`, ext:'fb2', lang:'ru', genre:'prose', size:300,
            title:index === 0 ? 'Сетка 0. ' + 'Очень длинное название сборника разных произведений '.repeat(6) + 'Конец названия' : `Сетка ${index}. Короткая книга`,
            author:index === 0 || index === 2 ? Array.from({length:40}, (_, author) => `Автор ${author + 1} Фамилия Имя Отчество`).join(', ') : 'Краткий Автор',
            series:index === 0 || index === 2 ? 'Длинная серия со всеми важными подробностями '.repeat(5) + 'Конец серии' : '',
        }));
        let galleryFixture = 'actual';
        const suggestionRequests = new Map();
        const suggestionScopes = [];
        const searchRequests = [];
        const profilePreferenceReplies = [];
        const invalidBookRequests = [];
        const inactiveReaderRequests = [];
        let releaseBatch, catalogConfigGate, failCatalogConfig = false;
        const batchGate = new Promise(resolve => {releaseBatch = resolve;});
        await page.routeWebSocket('**', socket => {
            let batchRequest;
            const server = socket.connectToServer(), suggestions = new Map(), configs = new Set(), galleries = new Set();
            socket.onMessage(message => {
                const request = JSON.parse(String(message));
                if (request.action === 'prepare-batch-download' && request.wantProgress) batchRequest = request.requestId;
                if (request.query && /search/i.test(request.action)) searchRequests.push({action:request.action,from:request.from,query:request.query});
                if (request.action === 'get-book-info' && !request.bookUid) invalidBookRequests.push({card: request.card, readerOnly: request.readerOnly, url: page.url()});
                if (request.action === 'get-book-info' && request.readerOnly && !page.url().includes('#/reader')) inactiveReaderRequests.push(request.bookUid);
                if (request.action === 'catalog-suggest') {
                    suggestions.set(request.requestId, request.options);
                    suggestionScopes.push({query:request.options.query,kind:request.options.kind,filters:request.options.filters});
                    suggestionRequests.set(request.options.query, (suggestionRequests.get(request.options.query) || 0) + 1);
                }
                if (request.action === 'get-config') configs.add(request.requestId);
                if (cardGridFixture && request.action === 'bookSearch') {
                    socket.send(JSON.stringify({requestId:request.requestId,_rok:1}));
                    socket.send(JSON.stringify({requestId:request.requestId,found:gridBooks,totalFound:gridBooks.length,inpxHash:'card-grid-fixture'}));
                    return;
                }
                if (request.action === 'get-book-gallery') galleries.add(request.requestId);
                if (externalFixture && request.action === 'get-discovery-shelves') {
                    socket.send(JSON.stringify({requestId: request.requestId, _rok: 1}));
                    socket.send(JSON.stringify({requestId: request.requestId, shelves: [{id: 'external', source: 'external', sourceName: 'Тестовая витрина',
                        title: 'Тестовая витрина', updatedAt: Date.now(), items: Array.from({length: 48}, (_, id) => ({id, title: `Тестовая книга ${id + 1}`,
                            author: 'Тестовый автор', ext: 'fb2', discoveryMissingLocal: true}))}]}));
                    return;
                }
                server.send(message);
            });
            server.onMessage(message => {
                const response = JSON.parse(String(message));
                if (batchRequest != null && response.requestId === batchRequest && !response._rok &&
                    !(response._progress && response.progress.done === 0)) {
                    if (!response._progress) batchRequest = undefined;
                    batchGate.then(() => socket.send(message));
                    return;
                }
                if (configs.has(response.requestId) && !response._rok) {
                    configs.delete(response.requestId);
                    if (failCatalogConfig && page.url().includes('#/books')) {
                        failCatalogConfig = false;
                        message = JSON.stringify({requestId:response.requestId,error:'Тестовая ошибка конфигурации'});
                    }
                    if (response.currentUserProfile) profilePreferenceReplies.push(response.currentUserProfile.personalRecommendationsEnabled);
                    if (catalogConfigGate) {
                        catalogConfigGate.then(() => socket.send(message));
                        return;
                    }
                    if (externalFixture) {
                        response.discovery = {...response.discovery, enabled: true, externalSource: 'web-page', externalName: 'Тестовая витрина', externalUrl: 'https://example.invalid/catalog'};
                        socket.send(JSON.stringify(response)); return;
                    }
                }
                if (suggestions.has(response.requestId) && !response._rok) {
                    const {query,kind} = suggestions.get(response.requestId);
                    suggestions.delete(response.requestId);
                    // Compatibility: an older server's warming response must not make the client poll.
                    if (query === 'Тест') message = JSON.stringify({requestId:response.requestId, query, warming:true, groups:[], corrections:[], progress:{done:20, total:100}});
                    else if (query === 'Кост') message = JSON.stringify({...response, limited:true});
                    else if (query === 'Туман' && kind === 'title') message = JSON.stringify({...response,
                        groups:[...response.groups,{kind:'author',items:[{name:'Туман лишний автор',count:1}]},{kind:'series',items:[{name:'Туман лишняя серия',count:1}]}],
                        corrections:[{kind:'author',query:'Туман лишняя коррекция'}]});
                    // A real library can respond after the 500 ms automatic search changes the route.
                    setTimeout(() => socket.send(message), 800); return;
                }
                if (galleries.has(response.requestId) && !response._rok) {
                    galleries.delete(response.requestId);
                    if (galleryFixture === 'empty-limited') message = JSON.stringify({...response, images:[], limited:true, omitted:20});
                }
                socket.send(message);
            });
        });
        page.on('pageerror', error => errors.push(error.message));
        page.on('console', message => {if (/Failed to resolve component/.test(message.text())) errors.push(message.text());});
        const screenshot = name => page.screenshot({path: path.join(directory, name + '.png'), animations: 'disabled'});
        const geometry = async(label) => {
            await pause(150);
            const result = await page.evaluate(() => {
                const page = document.querySelector('.catalog-page');
                const scrollers = page ? [page, ...page.querySelectorAll('*')].filter(node => ['auto', 'scroll'].includes(getComputedStyle(node).overflowY)
                    && node.scrollHeight > node.clientHeight + 8 && node.clientHeight > 30).map(node => node.className) : [];
                const right = page?.getBoundingClientRect().right || innerWidth;
                const overflow = page ? [...page.querySelectorAll('*')].filter(node => node.getBoundingClientRect().right > right + 1)
                    .slice(0, 8).map(node => ({tag: node.tagName, className: node.className, width: node.getBoundingClientRect().width})) : [];
                return {width: innerWidth, documentWidth: document.documentElement.scrollWidth, pageWidth: page?.scrollWidth, mainWidth: page?.clientWidth, scrollers, overflow};
            });
            assert(result.documentWidth <= result.width + 1, label + ': document overflow ' + JSON.stringify(result));
            if (result.mainWidth) assert(result.pageWidth <= result.mainWidth + 1, label + ': page overflow ' + JSON.stringify(result));
            assert(result.scrollers.length <= 1, label + ': nested scrolling ' + JSON.stringify(result));
            assert.equal(await page.locator('q-menu,q-file,q-pagination').count(), 0, 'Quasar components must be registered');
        };
        await page.goto(base + '/#/series-details?name=' + encodeURIComponent('Пять томов'));
        await page.locator('.catalog-volume').first().waitFor();
        assert.equal(await page.locator('.catalog-volume button, .catalog-book-grid .book-tile__progress').count(),0,'Guests see no personal series state');
        await page.getByRole('link', {name:'Профиль', exact:true}).click();
        await page.getByRole('region', {name:'Текущий профиль'}).getByRole('button', {name:'Войти', exact:true}).click();
        await page.getByRole('textbox', {name: 'Логин', exact: true}).fill('admin');
        await page.getByRole('textbox', {name: 'Пароль', exact: true}).fill('discovery-browser-test');
        await page.getByRole('button', {name: 'OK', exact: true}).click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        await page.getByRole('navigation', {name: 'Разделы библиотеки'}).waitFor();
        await page.goto(base + '/#/');
        await page.waitForURL(url => url.hash === '#/overview');
        const input = page.locator('.catalog-search-panel__main input').first();
        // A slow first configuration reply must not erase a query typed during initialization.
        let releaseCatalogConfig;
        failCatalogConfig = true;
        catalogConfigGate = new Promise(resolve => { releaseCatalogConfig = resolve; });
        try {
            await page.getByRole('link', {name: 'Каталог', exact: true}).click();
            await page.locator('.search--shelves').waitFor();
            assert.equal(await input.isVisible(),false,'Wait for restored search settings before accepting a query');
        } finally {
            catalogConfigGate = null;
            releaseCatalogConfig();
        }
        const notice = page.locator('.search--shelves [role="alert"]').filter({hasText:'Тестовая ошибка конфигурации'});
        await notice.waitFor();
        assert.equal(await page.locator('.search--shelves .loading-state').count(),0);
        await notice.getByRole('button',{name:'Повторить',exact:true}).click();
        await input.waitFor();
        assert.equal(await notice.count(),0);
        await page.goto(base + '/#/books?lang=ru');
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('lang') === 'ru' && url.hash.includes('limit='));
        // A lone query follows the selected field without a hidden title filter.
        // Theme changes must preserve the same primary field immediately.
        for (const [section,label,field] of [['Авторы','Автор','author'],['Серии','Серия','series'],['Названия','Название книги','title']]) {
            await input.fill('Туман');await input.press('Enter');
            await page.locator('.catalog-search-panel__section').click();
            await page.getByRole('option',{name:section,exact:true}).click();
            await page.waitForURL(url=>new URLSearchParams(url.hash.split('?')[1]).get(field)==='*Туман');
            assert.equal(await input.getAttribute('aria-label'),label);
            const params=new URLSearchParams(page.url().split('?')[1]);
            for(const other of ['author','series','title'].filter(name=>name!==field))assert(!params.get(other),'Switching a single query must clear the previous field');
            await input.press('Escape');
            await page.getByRole('navigation',{name:'Разделы библиотеки'}).waitFor();
            assert.equal(await input.getAttribute('aria-label'),label);
            assert.equal(await input.inputValue(),'Туман');
            await input.fill('Туман');await input.press('Enter');
            for(let i=0;i<30&&!searchRequests.some(request=>request.from===field&&request.query[field]==='*Туман');i++)await pause(100);
            assert(searchRequests.some(request=>request.from===field&&request.query[field]==='*Туман'),field+' reaches the server in the selected query field');
            await screenshot('search-'+field+'-1440');
            await page.setViewportSize({width:320,height:780});await geometry('search '+field+' 320');
            await screenshot('search-'+field+'-320');await page.setViewportSize({width:1440,height:1000});
        }
        await page.goto(base+'/#/series?lang=ru&author=*Туман&title=*Туман');
        await page.locator('.catalog-search-panel__extra input').last().waitFor();
        assert.equal(await input.getAttribute('aria-label'),'Серия');
        assert.deepEqual(await page.locator('.catalog-search-panel__extra .catalog-text-field__input input').evaluateAll(nodes=>nodes.map(node=>node.value)),['Туман','Туман']);
        await page.goto(base+'/#/books?lang=ru');
        // Hash navigation can finish while the previous "Серия" field is still mounted.
        const titleInput = page.locator('.catalog-search-panel__main input[aria-label="Название книги"]');
        await titleInput.fill('Те'); await titleInput.press('Enter');
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('title') === '*Те');
        await pause(600);
        assert.equal(suggestionRequests.get('Те') || 0, 0, 'Two characters still allow ordinary Enter search but never request suggestions');
        await input.fill('😀а'); await pause(600);
        assert.equal(suggestionRequests.get('😀а') || 0, 0, 'Count Unicode characters rather than UTF-16 units');
        await input.fill('Тес');
        for (let i=0; i<30 && !suggestionRequests.get('Тес'); i++) await pause(100);
        assert(suggestionRequests.get('Тес') >= 1, 'Three characters request suggestions');
        await input.fill('Тест');
        const directSearch = page.getByRole('button', {name: 'Искать «Тест»', exact: true});
        await directSearch.waitFor();
        assert(await page.getByRole('button', {name: 'Найти', exact: true}).isEnabled(), 'Main search never waits for suggestions');
        assert.equal(await page.getByText('Подсказок нет. Можно искать по всему каталогу.', {exact:true}).count(), 0, 'Direct search is available before the delayed suggestion response');
        await directSearch.click();
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('title') === '*Тест');
        await input.click();
        await page.getByText('Подсказок нет. Можно искать по всему каталогу.', {exact:true}).waitFor();
        const requestsAfterReply = suggestionRequests.get('Тест');
        await pause(1800);
        assert.equal(suggestionRequests.get('Тест'), requestsAfterReply, 'Even a legacy warming response must not trigger periodic polling');
        assert.equal(await page.getByText(/Подготавливаем подсказки|20%/).count(), 0, 'No misleading preparation percentage is displayed');
        await screenshot('suggestions-no-wait-1440');
        await input.fill('Кост');
        await page.waitForURL(url => new URLSearchParams(url.hash.split('?')[1]).get('title') === '*Кост');
        await page.getByRole('option', {name: /Косточка/}).waitFor();
        await page.getByText('Показана часть совпадений. Полный результат — в поиске.', {exact:true}).waitFor();
        await page.setViewportSize({width:320, height:780});
        await pause(150);
        const suggestionGeometry = await page.locator('.catalog-suggestions').evaluate(node => ({left:node.getBoundingClientRect().left,
            right:node.getBoundingClientRect().right, width:innerWidth, scroll:node.scrollWidth, client:node.clientWidth}));
        assert(suggestionGeometry.left >= 0 && suggestionGeometry.right <= suggestionGeometry.width + 1
            && suggestionGeometry.scroll <= suggestionGeometry.client + 1, 'Suggestions and direct search fit mobile: ' + JSON.stringify(suggestionGeometry));
        await screenshot('suggestions-partial-320');
        await page.setViewportSize({width:1440, height:1000});
        await input.press('Escape'); await page.locator('.catalog-suggestions').waitFor({state: 'hidden'});
        await input.fill('Косто'); await page.getByRole('option', {name: /Косточка/}).waitFor();
        await input.press('ArrowDown');
        assert(await input.getAttribute('aria-activedescendant'));
        const catalogUrl = page.url();
        await input.press('Enter');
        await page.locator('.q-dialog [data-dialog-kind="book"]').getByRole('heading', {name: 'Косточка', exact: true}).waitFor();
        assert.equal(page.url(), catalogUrl, 'Choosing a title suggestion opens a preview without changing the search URL');
        await page.locator('.q-dialog [data-dialog-kind="book"]').getByRole('button', {name:'Поделиться книгой', exact:true}).click();
        await page.getByRole('menu', {name:'Поделиться книгой', exact:true}).getByRole('menuitem', {name:'Открыть страницу книги', exact:true}).click();
        await page.locator('.catalog-book-details').waitFor();
        assert.equal(new URLSearchParams(page.url().split('?')[1]).get('lang'), 'ru', 'Choosing a suggestion retains the language');
        await page.locator('.catalog-book-details').waitFor();
        assert(!page.url().includes('/reader'));
        const bookUrl = page.url();
        const gallery = page.locator('.fb2-gallery');
        await gallery.scrollIntoViewIfNeeded();
        await page.getByText('Показаны первые 18. Остальные иллюстрации доступны в читалке.', {exact:true}).waitFor();
        assert.equal(await gallery.locator('.fb2-gallery-image').count(), 18, 'The real gallery endpoint returns a bounded preview');
        await screenshot('gallery-limited-1440');
        const {viewer, thumbnail} = await openIllustration(page, gallery, 2);
        await page.keyboard.press('Escape');
        await viewer.waitFor({state: 'hidden'});
        // The dialog can leave the accessibility tree before its closing transition restores focus.
        await page.waitForFunction(node => node === document.activeElement, await thumbnail.elementHandle());
        assert.equal(page.url(), bookUrl, 'Opening and closing an illustration keeps the book page');
        galleryFixture = 'empty-limited';
        await page.reload();
        await page.locator('.fb2-gallery').scrollIntoViewIfNeeded();
        await page.getByText('Превью иллюстраций ограничено. Откройте книгу в читалке.', {exact:true}).waitFor();
        assert.equal(await page.getByText('Иллюстрации не найдены', {exact:true}).count(), 0, 'A bounded empty preview does not claim that the book has no illustrations');
        assert.equal(await page.locator('.fb2-gallery .loading-state').count(), 0);
        galleryFixture = 'actual';
        await page.locator('.library-book-actions').getByRole('button', {name: 'Читать', exact: true}).click();
        await page.locator('.reader-body').getByText('Текст книги для проверки.', {exact: true}).first().waitFor();
        await page.goto(bookUrl);
        await page.locator('.catalog-book-details').waitFor();
        for (const width of [1440, 760, 390, 320]) {
            await page.setViewportSize({width, height: 900}); await geometry('book ' + width);
            await screenshot('book-light-' + width);
        }
        await page.getByRole('button', {name: 'Включить тёмную тему', exact: true}).click();
        await geometry('book dark 320'); await screenshot('book-dark-320');
        await page.getByRole('button', {name: 'Включить светлую тему', exact: true}).click();
        await page.setViewportSize({width: 1440, height: 1000});
        await page.locator('.book-actions-author').click();
        await page.getByRole('heading', {name: 'Толстой Лев', exact: true}).waitFor();
        await page.locator('.catalog-book-grid .book-tile').first().waitFor();
        const seriesZip = page.getByRole('button', {name: 'Скачать всю серию в ZIP', exact: true});
        assert.equal(await seriesZip.count(), 0);
        assert.equal(await page.locator('.catalog-book-grid .book-tile').count(), 2);
        assert.equal(new URLSearchParams(page.url().split('?')[1]).get('lang'), 'ru');
        const authorUrl = page.url();
        await page.goto(authorUrl.replace('lang=ru', 'lang=en'));
        await page.getByRole('button', {name:'Открыть карточку: Childhood', exact:true}).waitFor();
        assert.equal(await page.locator('.catalog-book-grid .book-tile').count(), 1, 'Language changes scope to the English edition');
        await page.goBack(); await page.getByRole('button', {name:'Открыть карточку: Косточка', exact:true}).waitFor();
        await page.goBack(); await page.locator('.catalog-book-details').waitFor();
        await page.locator('.book-actions-series').click();
        await page.getByRole('heading', {name: 'Рассказы', exact: true}).waitFor();
        await page.locator('.catalog-book-grid .book-tile').first().waitFor();
        assert.equal(await page.locator('.catalog-book-grid .book-tile').count(), 2);
        const nextDownload = page.waitForEvent('download');
        await seriesZip.click();
        try {await page.getByRole('button', {name:'ZIP · 0 из 3 · 0%', exact:true}).waitFor();}
        finally {releaseBatch();}
        const download = await nextDownload;
        const archive = new (require('node-stream-zip').async)({file: await download.path()});
        try {
            const entries = Object.values(await archive.entries()).filter(entry => !entry.isDirectory);
            assert.equal(entries.length, 3, 'The whole series includes the volume outside the current language filter');
            const titles = [];
            for (const entry of entries) {
                const fb2 = await archive.entryData(entry.name);
                titles.push(fb2.toString().match(/<book-title>([^<]+)<\/book-title>/)[1]);
            }
            assert.deepEqual(titles.sort(), ['Childhood', 'Косточка', 'После бала']);
        } finally {
            await archive.close();
        }
        await page.getByRole('button', {name: 'Следить за новинками', exact: true}).click();
        await page.getByRole('button', {name: 'В избранном', exact: true}).waitFor();
        await page.getByRole('button', {name: markThrough(1), exact: true}).click();
        await page.getByRole('button', {name: /^(Да|OK|ОК|Подтвердить)$/}).last().click();
        await page.getByText('Прочитано 1 из 2', {exact: false}).waitFor();
        for (const width of [1440, 390, 320]) {await page.setViewportSize({width, height: 900}); await geometry('series ' + width);}
        await screenshot('series-light-320');
        await checkSeriesProgress(page, base, screenshot);
        for(const [kind,label] of [['title','Книги'],['author','Авторы'],['series','Серии']]) {
            await page.goto(base + '/#/books?lang=ru');
            let field=input;
            if(kind!=='title') {
                const toggle=page.getByRole('button',{name:'Автор и серия',exact:true});
                if(await toggle.getAttribute('aria-expanded')!=='true')await toggle.click();
                field=page.locator('.catalog-search-panel__extra .catalog-text-field').nth(kind==='author'?0:1).locator('input').first();
            }
            await field.fill('Туман');
            const listId=await field.getAttribute('aria-controls');
            assert(listId,'Each field owns its suggestion listbox');
            const listbox=page.locator('#'+listId);
            const expected=kind==='title'?'Туман над рекой':kind==='author'?'Туман Автор':'Туман серия';
            // An exiting title menu includes its book's author in the option name.
            // Wait for this field's list, rather than matching that stale option.
            await listbox.getByText(label,{exact:true}).waitFor();
            await listbox.getByRole('option',{name:new RegExp('^'+expected)}).waitFor();
            assert.deepEqual((await listbox.locator('.catalog-suggestions__heading').allTextContents()).map(value=>value.trim()),[label],kind+' displays only matching field suggestions');
            assert.equal(await listbox.getByRole('option',{name:/лишни/}).count(),0,'Old mixed responses cannot leak groups or corrections into a named field');
            await field.press('Escape');
            await listbox.waitFor({state:'hidden'});
        }
        const fieldRequests=suggestionScopes.filter(request=>request.query==='Туман');
        assert.deepEqual([...new Set(fieldRequests.map(request=>request.kind))].sort(),['author','series','title']);
        assert(fieldRequests.every(request=>request.filters.lang==='ru'),'Field scopes retain catalog filters');
        await page.goto(base + '/#/books?lang=ru');
        const extraFieldsToggle=page.getByRole('button',{name:'Автор и серия',exact:true});
        if(await extraFieldsToggle.getAttribute('aria-expanded')!=='true')await extraFieldsToggle.click();
        const authorField=page.locator('.catalog-search-panel__extra .catalog-text-field').first().locator('input').first();
        await authorField.fill('Толс');
        const authorListbox=page.locator('#'+await authorField.getAttribute('aria-controls'));
        await authorListbox.getByRole('option', {name:/^Толстой Лев/}).waitFor();
        await authorListbox.getByRole('option', {name:/^Толстой Лев/}).click();
        await page.getByRole('heading', {name:'Толстой Лев', exact:true}).waitFor();
        await page.getByRole('button', {name:'Открыть карточку: Косточка', exact:true}).waitFor();
        assert.equal(new URLSearchParams(page.url().split('?')[1]).get('lang'), 'ru', 'Author suggestions retain the language');
        assert.equal(await page.locator('.catalog-book-grid .book-tile').count(), 2);
        await page.goto(base + '/#/books?lang=ru&title=*Кост');
        await page.getByRole('button', {name: 'Открыть карточку: Косточка', exact: true}).click();
        const preview = page.locator('.q-dialog [data-dialog-kind="book"]');
        await preview.getByRole('button', {name: 'Полное описание', exact: true}).click();
        const details = page.locator('.q-dialog [data-dialog-kind="book-info"]');
        const dialogGallery = details.locator('.fb2-gallery');
        await dialogGallery.scrollIntoViewIfNeeded();
        const {viewer: mobileViewer} = await openIllustration(page, dialogGallery, 18, true);
        await screenshot('gallery-viewer-320');
        await mobileViewer.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await mobileViewer.waitFor({state: 'hidden'});
        assert(await details.isVisible(), 'Closing the viewer leaves the book details open');
        await details.getByRole('button', {name: 'Назад к книге', exact: true}).click();
        await preview.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await preview.waitFor({state: 'hidden'});
        await page.locator('.library-result-card__author').first().click();
        await page.getByRole('heading', {name:'Толстой Лев', exact:true}).waitFor();
        await page.getByRole('button', {name:'Открыть карточку: Косточка', exact:true}).waitFor();
        assert.equal(new URLSearchParams(page.url().split('?')[1]).get('lang'), 'ru', 'Clicking the author on a search result retains language');
        assert.equal(await page.locator('.catalog-book-grid .book-tile').count(), 2);
        await page.getByRole('link', {name:'Авторы', exact:true}).click();
        assert.equal(new URLSearchParams(page.url().split('?')[1]).get('lang'), 'ru', 'Alphabet navigation retains the scope');
        await page.goto(base + '/#/authors?lang=RU');
        const language = page.locator('.catalog-index-filters .q-select').first();
        await language.click();
        const languageMenu = page.getByRole('listbox');
        await languageMenu.getByRole('option',{name:'EL',exact:true}).waitFor();
        assert.equal(await languageMenu.getByRole('option', {name:'RU', exact:true}).getAttribute('aria-selected'), 'true');
        assert.deepEqual((await languageMenu.getByRole('option').allTextContents()).map(label=>label.trim()), ['RU','EN','Все языки','EL']);
        await page.keyboard.press('Escape');
        const letters = page.locator('.catalog-page[aria-busy="false"] .catalog-alphabet strong');
        await letters.first().waitFor();
        const labels = await letters.allTextContents();
        assert(/^[А-ЯЁ]/u.test(labels[0]) && labels.indexOf('A') > 0 && labels.indexOf('7') > labels.indexOf('A'));
        await page.goto(base + '/#/authors');
        await page.locator('.catalog-alphabet button').first().waitFor();
        const readyAlphabet = page.locator('.catalog-page[aria-busy="false"]');
        await readyAlphabet.waitFor();
        let depth = 0;
        while (await readyAlphabet.locator('.catalog-alphabet button').count()) {
            const before = page.url();
            const buttons = readyAlphabet.locator('.catalog-alphabet button');
            const preferred = buttons.filter({hasText: /^К/});
            await (await preferred.count() ? preferred : buttons).first().click();
            await page.waitForFunction(before => location.href !== before, before);
            await readyAlphabet.locator('.catalog-alphabet button,.catalog-entities a').first().waitFor();
            assert(++depth < 40, 'Alphabet refinement must terminate');
        }
        assert(await page.locator('.catalog-entities a').count());
        assert(await page.locator('.catalog-breadcrumbs button').count() > 1);
        await geometry('alphabet'); await screenshot('alphabet-light-320');
        await page.locator('.catalog-breadcrumbs button').first().click();
        await page.locator('.catalog-alphabet button').first().waitFor();
        await page.getByRole('link', {name: 'Профиль', exact: true}).click();
        await page.getByRole('button', {name: /Telegram-бот/}).click();
        await page.getByText('Интерактивный бот выключен.', {exact: false}).waitFor();
        await page.setViewportSize({width: 1440, height: 1000});
        await page.getByRole('button', {name: 'Настройки библиотеки', exact: true}).click();
        await page.getByRole('tab',{name:'Управление сервером'}).click();
        await page.getByRole('button',{name:'Обслуживание',exact:true}).click();
        const backupHeading = page.locator('.admin-collapse-head').filter({hasText: /Бэкап|Резерв/}).first();
        await backupHeading.click();
        const panel = page.locator('.backup-panel'); await panel.getByRole('heading', {name: 'Защита и расписание'}).waitFor();
        await panel.getByLabel('Пароль копий (от 10 символов)', {exact: true}).fill('browser-backup-password');
        await panel.getByLabel('Повторите пароль', {exact: true}).fill('browser-backup-password');
        await panel.getByRole('button', {name: 'Сохранить настройки', exact: true}).click();
        await panel.getByText('Новые копии будут зашифрованы.', {exact: false}).waitFor();
        await panel.getByRole('button', {name: 'Создать копию', exact: true}).click();
        await panel.locator('.backup-panel__row').first().waitFor();
        await panel.locator('.backup-panel__row').getByRole('button', {name: 'Восстановить', exact: true}).click();
        await panel.getByLabel('Пароль копии (для зашифрованного файла)', {exact: true}).fill('browser-backup-password');
        await panel.getByRole('button', {name: 'Проверить копию', exact: true}).click();
        await panel.getByRole('heading', {name: 'Копия проверена', exact: true}).waitFor();
        await page.waitForFunction(() => !document.querySelector('.q-notification'), undefined, {timeout: 15000});
        await screenshot('backup-preview-1440');
        await page.setViewportSize({width: 320, height: 780}); await panel.locator('.backup-panel__preview').scrollIntoViewIfNeeded(); await screenshot('backup-preview-320');
        const modalGeometry = await page.locator('.library-dialog-card').evaluate(node => ({width: node.getBoundingClientRect().width, scroll: node.scrollWidth, viewport: innerWidth,
            scrollers: [node, ...node.querySelectorAll('*')].filter(item => ['auto','scroll'].includes(getComputedStyle(item).overflowY) && item.scrollHeight > item.clientHeight + 8 && item.clientHeight > 30).map(item => item.className)}));
        assert(modalGeometry.width <= modalGeometry.viewport && modalGeometry.scroll <= modalGeometry.width + 1, JSON.stringify(modalGeometry));
        assert(modalGeometry.scrollers.length <= 1, 'Backup dialog has one vertical scrollbar: ' + JSON.stringify(modalGeometry));
        await page.getByRole('button', {name: 'Закрыть окно', exact: true}).click();
        await page.goto(base + '/#/book');
        await page.getByRole('heading', {name: 'Не удалось открыть книгу', exact: true}).waitFor();
        externalFixture = true;
        await page.setViewportSize({width: 1440, height: 1000});
        await page.evaluate(() => {
            const saved = JSON.parse(localStorage.getItem('vuex') || '{}');
            saved.settings = {...saved.settings, discoveryExternalSource: 'web-page', discoveryExternalName: 'Тестовая витрина',
                discoveryExternalUrl: 'https://example.invalid/catalog', showDiscoveryExternal: true};
            localStorage.setItem('vuex', JSON.stringify(saved));
        });
        // A document navigation hydrates the synthetic source preferences saved above.
        await page.goto(base + '/?external-fixture=1#/bestsellers');
        const controls = page.getByRole('group', {name: 'Книг на странице', exact: true});
        await controls.waitFor();
        await page.waitForFunction(() => document.querySelectorAll('.discovery-shelf .library-result-card').length === 12);
        await controls.getByRole('button', {name: '24', exact: true}).click();
        await page.waitForFunction(() => document.querySelectorAll('.discovery-shelf .library-result-card').length === 24);
        assert.equal(await controls.getByRole('button', {name: '24', exact: true}).getAttribute('aria-pressed'), 'true');
        const cardHeight = (await page.locator('.discovery-shelf .library-result-card').first().boundingBox()).height;
        await page.getByRole('button', {name: 'Компактные карточки', exact: true}).click();
        await page.locator('.library-result-card--compact').first().waitFor();
        assert((await page.locator('.library-result-card--compact').first().boundingBox()).height < cardHeight, 'Compact mode actually reduces card height');
        assert.equal(await page.locator('.discovery-wrap').getByText('Тестовая витрина', {exact: true}).count(), 1, 'The external title is not repeated');
        for (const width of [1440, 390, 320]) {
            await page.setViewportSize({width, height: 900});
            assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), 'Discovery controls fit the viewport');
            await screenshot('discovery-controls-light-' + width);
        }
        await page.getByRole('button', {name: 'Включить тёмную тему', exact: true}).click();
        await screenshot('discovery-controls-dark-320');
        cardGridFixture = true;
        await page.goto(base + '/?card-grid-fixture=1#/books?title=*Сетка');
        await page.waitForFunction(() => document.querySelectorAll('.books-grid .library-result-card').length === 6);
        const cardGridGeometry = [];
        for (const width of [1440,320]) {
            await page.setViewportSize({width,height:1000}); await pause(150);
            const measured = await page.locator('.books-grid').evaluate(grid => ({width:innerWidth,scroll:grid.scrollWidth,client:grid.clientWidth,
                cards:[...grid.querySelectorAll('.library-result-card')].map(card => {
                    const box=card.getBoundingClientRect(), actions=card.querySelector('.library-result-card__actions').getBoundingClientRect();
                    const fields=Object.fromEntries(['title','author','series'].map(name => {
                        const field=card.querySelector('.library-result-card__'+name), rect=field?.getBoundingClientRect();
                        return [name,field ? {height:rect.height,lineHeight:parseFloat(getComputedStyle(field).lineHeight),scroll:field.scrollHeight,client:field.clientHeight} : null];
                    }));
                    return {top:box.top,bottom:box.bottom,height:box.height,left:box.left,right:box.right,actionsBottom:actions.bottom,fields};
                })}));
            assert(measured.scroll<=measured.client+1 && measured.cards.every(card => card.left>=0 && card.right<=width+1), 'Cards fit the viewport: '+JSON.stringify(measured));
            const rows=[];
            for(const card of measured.cards) {
                let row=rows.find(row => Math.abs(row.top-card.top)<1);
                if(!row){row={top:card.top,bottom:card.bottom,height:card.height,cards:[]};rows.push(row);}
                row.cards.push(card);
                assert(card.height<380, 'Long metadata must not create a tall card');
                for(const [field,lines] of [['title',2],['author',2],['series',1]])
                    if(card.fields[field]) assert(card.fields[field].height<=card.fields[field].lineHeight*lines+1, field+' is clamped');
            }
            assert(rows.length>=3);
            for(const row of rows) {
                assert(Math.max(...row.cards.map(card=>card.height))-Math.min(...row.cards.map(card=>card.height))<=1,'Cards in a row have equal height');
                assert(Math.max(...row.cards.map(card=>card.actionsBottom))-Math.min(...row.cards.map(card=>card.actionsBottom))<=1,'Actions align at the bottom of each row');
            }
            for(let i=1;i<rows.length;i++)assert(rows[i].top-rows[i-1].bottom<=20+1,'Rows have no inherited empty track space');
            assert(rows.at(-1).height<rows[0].height-10,'Short rows do not inherit the tallest row height');
            assert(measured.cards[0].fields.author.scroll>measured.cards[0].fields.author.client,'The long author fixture exercises actual clipping');
            cardGridGeometry.push({width,rows:rows.map(row=>({height:row.height,count:row.cards.length}))});
            await screenshot('result-cards-long-'+width);
        }
        const firstCard=page.locator('.books-grid .library-result-card').first();
        assert.equal(await firstCard.locator('.library-result-card__title').textContent(),gridBooks[0].title);
        assert.equal(await firstCard.locator('.library-result-card__author').textContent(),gridBooks[0].author);
        await firstCard.locator('.library-result-card__title').click();
        const fullPreview=page.locator('.q-dialog [data-dialog-kind="book"]');
        await fullPreview.waitFor();
        assert.equal(await fullPreview.getByRole('heading',{level:2}).textContent(),gridBooks[0].title);
        assert.deepEqual((await fullPreview.locator('.book-actions-author').textContent()).split(',').map(value=>value.trim()),gridBooks[0].author.split(',').map(value=>value.trim()));
        assert((await fullPreview.locator('.book-actions-series').textContent()).includes(gridBooks[0].series));
        const seriesHref=await fullPreview.locator('.book-actions-series').getAttribute('href');
        assert.equal(new URLSearchParams(seriesHref.split('?')[1]).get('name'),gridBooks[0].series);
        for(const enabled of [false,true]) {
            await page.setViewportSize({width:1440,height:1000});
            await page.goto(base+'/#/profile');
            await page.getByRole('button',{name:/^Профили и личные настройки/}).click();
            const preference=page.getByRole('switch',{name:'Персональные рекомендации',exact:true});
            await preference.waitFor();assert.equal(await preference.getAttribute('aria-checked'),String(!enabled));
            await preference.click();const replies=profilePreferenceReplies.length;
            await page.getByRole('button',{name:'Сохранить изменения',exact:true}).click();
            for(let i=0;i<100&&!profilePreferenceReplies.slice(replies).includes(enabled);i++)await pause(100);
            assert(profilePreferenceReplies.slice(replies).includes(enabled),'The saved profile preference is returned by the server');
            await page.reload();
            await page.getByRole('button',{name:/^Профили и личные настройки/}).click();
            await preference.waitFor();assert.equal(await preference.getAttribute('aria-checked'),String(enabled));
            await preference.scrollIntoViewIfNeeded();await screenshot('profile-recommendations-'+enabled+'-1440');
            await page.getByRole('button',{name:'Закрыть',exact:true}).click();
        }
        await checkRandomBook(page, base);
        assert.deepEqual(errors, []);
        assert.deepEqual(invalidBookRequests, [], 'Deactivated book pages must not reload with an empty UID');
        assert.deepEqual(inactiveReaderRequests, [], 'A cached reader must not prepare documents while another page is active');
        await fs.writeJson(path.join(directory, 'result.json'), {base, errors, depth, cardGridGeometry, suggestionScopes, searchRequests, suggestionRequests: Object.fromEntries(suggestionRequests)}, {spaces: 2});
        console.log('Catalog discovery browser: OK. Artifacts: ' + directory);
    } catch (error) {
        if (browser) {const page = browser.contexts().flatMap(context => context.pages())[0]; if (page) {await page.screenshot({path: path.join(directory, 'failure.png')}).catch(() => {}); await fs.writeFile(path.join(directory, 'failure.html'), await page.content());}}
        console.error(output); throw error;
    } finally {if (browser) await browser.close(); if (child) child.kill();}
})().catch(error => {console.error(error); process.exitCode = 1;});
