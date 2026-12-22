// Optional integration test: npm run build:client, then pass the standalone Rust server as argv[2].
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {join, resolve} = require('node:path');
const os = require('node:os');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {setTimeout: sleep} = require('node:timers/promises');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const {unusedPort} = require('./binary-smoke-test');
const {connect, signIn, title, password, waitFor, zip} = require('./rust-events-tests');

async function fixtures(dir) {
    const web = resolve(require('../build/dist-dir'), 'tmp/public');
    const files = await fs.readdir(web, {recursive:true, withFileTypes:true});
    const entries = await Promise.all(files.filter(item => item.isFile()).map(async item => {
        const path = join(item.parentPath, item.name);
        return [path.slice(web.length + 1).replaceAll('\\', '/'), await fs.readFile(path)];
    }));
    const archive = join(dir, 'ui.zip');
    await zip(archive, entries);
    await fs.writeFile(join(dir, 'web.json'), JSON.stringify({data: (await fs.readFile(archive)).toString('base64')}));
    const fb2 = '<FictionBook><description><title-info><book-title>'+title+'</book-title><lang>ru</lang></title-info></description>'+
        '<body><section><title><p>Начало</p></title><p>Сноска <a type="note" href="#n1">[1]</a></p>'+
        '<p>Длинный текст для проверки позиции чтения.</p>'.repeat(400)+'</section></body>'+
        '<body name="notes"><section id="n1"><title><p>1</p></title><p>Текст примечания</p></section></body></FictionBook>';
    const row = ['Тестов,Автор:','sf:',title,'',0,1,Buffer.byteLength(fb2),1,0,'fb2','2026-11-17','ru',0,''].join('\x04');
    await zip(join(dir,'books.inpx'), [['collection.info','Синхронизация\n'],['books.inp',row+'\n']]);
    await zip(join(dir,'books.zip'), [['1.fb2',fb2]]);
    await fs.writeFile(join(dir,'config.json'),JSON.stringify({server:{host:'127.0.0.1',root:'/reader'},inpxCheckInterval:0,
        allowAnonymousAccess:true,librarySources:[{id:'main',inpx:join(dir,'books.inpx')}]}));
}

async function browserClient(browser, url, errors, checkGuest = false) {
    const page = await browser.newPage({viewport:{width:1440,height:940}, serviceWorkers:'block'});
    await page.emulateMedia({colorScheme:'light'});
    await page.addInitScript(() => {
        if (!localStorage.getItem('vuex')) localStorage.setItem('vuex',
            JSON.stringify({settings:{themeMode:'auto',uiTheme:'emerald',defaultsSet:true}}));
    });
    page.setDefaultTimeout(10000);
    page.on('pageerror', error => errors.push(error.message));
    const state = {page, patches:[], configs:0, subscriptions:0, drop:false};
    await page.routeWebSocket('**/ws', socket => {
        const server = socket.connectToServer();
        state.disconnect = () => socket.close({code:1012});
        socket.onMessage(raw => {
            const request = JSON.parse(String(raw));
            if (request.action === 'get-config') state.configs++;
            if (request.action === 'subscribe-client-events') state.subscriptions++;
            if (request.action === 'update-reader-preferences') state.patches.push(request.preferences);
            if (request.action === state.holdNext) {
                state.heldId = request.requestId;
                state.holdNext = null;
                state.release = null;
            }
            server.send(raw);
        });
        server.onMessage(raw => {
            const event = JSON.parse(String(raw));
            if (event.error?.includes('Файл профилей изменился')) errors.push(event.error);
            if (state.drop && event.type === 'client-event' && event.kind === 'reader') return;
            if (state.heldId != null && event.requestId === state.heldId && !event._rok) {
                state.heldId = null;
                state.release = () => socket.send(raw);
                return;
            }
            socket.send(raw);
        });
    });
    await page.goto(url+'#/profile');
    const login = page.getByRole('region',{name:'Текущий профиль'}).getByRole('button',{name:'Войти',exact:true});
    await login.waitFor();
    if (checkGuest) {
        await page.locator('.theme-panel__toggle').first().click();
        await page.waitForFunction(()=>JSON.parse(localStorage.getItem('vuex')).settings.readerFollowAppTheme === true);
        assert.deepEqual(state.patches,[]);
    }
    await login.click();
    const dialog = page.getByRole('dialog');
    await dialog.locator('input[name=username]').fill('admin');
    await dialog.locator('input[name=password]').fill(password);
    await dialog.getByRole('button',{name:'OK', exact:true}).click();
    await page.locator('.profile-bottom .profile-logout').waitFor();
    return state;
}

async function checkMobileToolbar(page, buttons) {
    const bar = page.locator('.reader-mobile-bar--with-contents');
    for (const width of [390, 360, 320]) {
        await page.setViewportSize({width, height:844});
        await bar.waitFor();
        await page.evaluate(() => document.fonts.ready);
        const layout = await bar.evaluate(el => {
            const labels = [...el.querySelectorAll('.reader-mobile-btn .block')];
            const contents = labels.find(label => label.textContent === 'Содержание');
            const text = document.createRange();
            text.selectNodeContents(contents);
            return {
                buttons:labels.length,
                lines:text.getClientRects().length,
                clipped:labels.filter(label => label.scrollWidth > label.clientWidth + 1).map(label => label.textContent),
                fits:el.getBoundingClientRect().right <= innerWidth && el.scrollWidth <= el.clientWidth + 1
            };
        });
        assert.deepEqual(layout,{buttons,lines:1,clipped:[],fits:true},'Reader toolbar with ' + buttons + ' buttons at ' + width + ' px');
    }
}

async function check(browser, base, mobile, errors) {
    const identity = await signIn(mobile);
    const send = (action, data) => mobile.send(action, {...identity, ...data});
    const other = await send('create-user-profile',{profile:{name:'Другой читатель',login:'other-reader',password:'other-test-password'}});
    assert(other.user?.id, other.error);
    const uid = (await send('bookSearch',{query:{title:'='+title,del:'0'}})).found[0]._uid;
    const set = async value => {
        const answer = await send('update-reader-preferences',{preferences:{followAppTheme:value,readerPreferencesVersion:3}});
        assert.equal(answer.preferences.followAppTheme, value);
    };
    const read = async() => {
        const state = await send('get-reader-state',{bookUid:uid});
        assert(state.preferences, state.error || 'Missing reader state');
        return state.preferences;
    };
    await send('update-reader-preferences',{preferences:{theme:'sepia',followAppTheme:false,fontSize:18}});
    const url = base+'/reader/';
    const [a,b] = await Promise.all([browserClient(browser,url,errors,true),browserClient(browser,url,errors)]);
    await a.page.goto(url+'#/reader?bookUid='+encodeURIComponent(uid));
    await a.page.locator('.reader-page.reader-theme-sepia .reader-scroll').waitFor();
    await a.page.locator('.reader-scroll a[data-reader-target="n1"]').first().click();
    const note = a.page.getByRole('dialog',{name:'Примечание'});
    await note.getByText('Текст примечания',{exact:true}).waitFor();
    assert(await note.evaluate(el => {
        const style = getComputedStyle(el);
        const sample = document.createElement('span');
        sample.style.backgroundColor = 'var(--reader-surface)';
        el.append(sample);
        const expected = getComputedStyle(sample).backgroundColor;
        sample.remove();
        return style.backgroundColor === expected && style.color !== expected;
    }), 'Footnote must use the current light surface, not the dark fallback');
    await note.getByRole('button',{name:'Закрыть примечание'}).click();
    await checkMobileToolbar(a.page, 5);
    const silent = await browser.newPage({storageState:await a.page.context().storageState(), serviceWorkers:'block'});
    silent.setDefaultTimeout(10000);
    await silent.addInitScript(() => { delete window.SpeechSynthesisUtterance; });
    await silent.goto(a.page.url());
    await checkMobileToolbar(silent, 4);
    await silent.close();
    console.log('Mobile reader toolbar fits 320, 360 and 390 px with and without speech');
    await a.page.setViewportSize({width:1440,height:940});
    await a.page.locator('.reader-toolbar .la-sliders-h').first().click();
    await b.page.getByRole('button',{name:'Настройки библиотеки',exact:true}).click();
    await b.page.getByText('Оформление и интерфейс',{exact:true}).first().click();
    const reader = a.page.locator('.reader-follow-theme-toggle');
    const panel = b.page.getByRole('dialog').locator('.theme-panel__toggle');
    const expect = (toggle, value) => waitFor(() => toggle.getAttribute('aria-checked'), v => v === String(value), 'toggle expected '+value);
    const both = async value => {
        await Promise.all([expect(reader,value),expect(panel,value)]);
        assert.equal((await read()).followAppTheme,value);
    };
    await both(false);
    const position = await a.page.locator('.reader-scroll').evaluate(el => {el.scrollTop = 470;return el.scrollTop;});
    assert(position > 0);
    await set(true);
    await both(true);
    await a.page.locator('.reader-page.reader-theme-light').waitFor();
    await a.page.emulateMedia({colorScheme:'dark'});
    await a.page.locator('.reader-page.reader-theme-dark').waitFor();
    await a.page.emulateMedia({colorScheme:'light'});
    await a.page.locator('.reader-page.reader-theme-light').waitFor();
    await set(false);
    await both(false);
    await a.page.locator('.reader-page.reader-theme-sepia').waitFor();
    await sleep(600);
    assert.equal(await a.page.locator('.reader-scroll').evaluate(el=>el.scrollTop),position);
    assert.deepEqual(a.patches,[]);
    assert.deepEqual(b.patches,[]);
    console.log('Guest setting isolated. Mobile edits, OS light/dark and manual sepia restored without echo or lost position');
    await panel.click();
    await both(true);
    await panel.click();
    await both(false);
    await reader.click();
    await both(true);
    await a.page.locator('.reader-theme-switch--themes button').nth(3).click();
    await both(false);
    assert.deepEqual(a.patches.at(-1),{theme:'sepia',followAppTheme:false});
    assert.deepEqual(b.patches,[{followAppTheme:true},{followAppTheme:false}]);
    console.log('Both web controls sync and manual theme disables following');
    b.holdNext = 'update-reader-preferences';
    await panel.click();
    await waitFor(async()=>b.release, Boolean, 'first write response');
    await expect(reader,true);
    await panel.click();
    await expect(panel,false);
    b.release();
    await both(false);
    assert.deepEqual(b.patches.slice(-2),[{followAppTheme:true},{followAppTheme:false}]);
    console.log('A second toggle survived the delayed response to the first');
    for (const value of [true,false]) {
        a.drop = true;
        await set(value);
        await expect(panel,value);
        await expect(reader,!value);
        const count = a.patches.length;
        await a.page.locator('.reader-stepper').first().locator('button').last().click();
        await waitFor(async()=>a.patches.length,n=>n>count,'font edit');
        assert.deepEqual(Object.keys(a.patches.at(-1)),['fontSize']);
        // The sender receives no event. Its toggle updates on the font save
        // acknowledgement, so wait for that before reading the server snapshot.
        await both(value);
        assert.equal((await read()).fontSize,a.patches.at(-1).fontSize);
        a.drop = false;
    }
    console.log('Stale font edits preserved both true and false');
    const before = a.configs;
    const current = await send('get-reader-state',{bookUid:uid});
    const progress = await send('update-reader-progress',{bookUid:uid,progress:{percent:0.31,
        baseRevision:current.progress?.revision || 0, generation:current.progressGeneration || 0}});
    assert.equal(progress.progress?.percent,0.31,progress.error);
    await sleep(350);
    assert.equal(a.configs,before,'A book event must not fetch config');
    a.drop = true;
    await set(true);
    await expect(panel,true);
    a.drop = false;
    await a.page.evaluate(()=>document.dispatchEvent(new Event('visibilitychange')));
    await both(true);
    const subscriptions = a.subscriptions;
    a.drop = true;
    await set(false);
    await expect(panel,false);
    a.drop = false;
    await a.disconnect();
    await waitFor(async()=>a.subscriptions,n=>n>subscriptions,'subscribe again',300);
    await both(false);
    assert.equal((await read()).theme,'sepia');
    console.log('Visibility and reconnection recovered missed changes');

    await b.page.keyboard.press('Escape');
    await panel.waitFor({state:'hidden'});
    b.holdNext = 'get-config';
    b.release = null;
    await set(true);
    await waitFor(async()=>b.release, Boolean, 'hold a snapshot from profile A');
    await expect(reader,true);
    await b.page.getByRole('button',{name:'Сменить', exact:true}).click();
    await b.page.locator('.profiles-box .profile-card').filter({hasText:'Другой читатель'})
        .getByRole('button',{name:'Выбрать',exact:true}).click();
    const credentials = b.page.locator('.credentials-form');
    await credentials.locator('input[name=password]').fill('other-test-password');
    await credentials.locator('input[name=password]').press('Enter');
    await credentials.waitFor({state:'hidden'});
    await b.page.locator('.profile-title-row h2').filter({hasText:'Другой читатель'}).waitFor({state:'attached'});
    const otherPanel = b.page.locator('.profile-page .theme-panel__toggle');
    await expect(otherPanel,false);
    b.release();
    await sleep(350);
    await expect(otherPanel,false);
    assert.equal((await read()).followAppTheme,true);
    assert.deepEqual(errors,[]);
    console.log('A delayed profile A snapshot did not change profile B');
}

async function main() {
    const parent = await fs.realpath(os.tmpdir());
    const dir = await fs.mkdtemp(join(parent,'inpx-theme-'));
    const errors = [];
    let child, browser, mobile, exited, logs = '';
    try {
        await fixtures(dir);
        const port=await unusedPort(), base='http://127.0.0.1:'+port;
        child = spawn(resolve(process.argv[2]), ['--standalone','--port='+port,'--host=127.0.0.1','--data-dir='+join(dir,'data'),
            '--config='+join(dir,'config.json'),'--web-bundle='+join(dir,'web.json'),'--admin-password='+password],
        {windowsHide:true,stdio:['ignore','pipe','pipe'],env:{...process.env,INPX_LIBRARY_SOURCES:'',INPX_REQUIRE_AUTH:'false',
            INPX_AUTH_MODE:'local',INPX_ALLOW_ANONYMOUS_ACCESS:'true',INPX_ADMIN_PASSWORD:password}});
        exited=once(child,'exit');
        for (const stream of [child.stdout,child.stderr]) stream.on('data',data=>{logs=(logs+data).slice(-1000);});
        await waitFor(()=>fetch(base+'/ready').then(r=>r.ok).catch(()=>false),ok=>ok,'Server not ready',400);
        mobile = await connect(base,'/reader');
        browser = await chromium.launch({headless:true, executablePath:process.env.INPX_CHROMIUM_PATH || undefined});
        await check(browser, base, mobile, errors);
    } catch (error) {
        console.error(errors,logs);
        if (browser) for (const context of browser.contexts()) for (const page of context.pages())
            console.error(page.url(),(await page.locator('body').innerText()).slice(0,350));
        throw error;
    } finally {
        await browser?.close();
        mobile?.close();
        if (child) {child.kill();await exited;}
        if (resolve(dir) === await fs.realpath(dir) && dir.startsWith(join(parent,'inpx-theme-')))
            await fs.rm(dir,{recursive:true,force:true,maxRetries:4});
    }
}
main().catch(error=>{console.error(error);process.exitCode=1;});
