// Optional integration test. Pass the standalone server and its packaged public.json.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {join, resolve} = require('node:path');
const os = require('node:os');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {randomUUID} = require('node:crypto');
const {chromium, devices} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const {unusedPort} = require('./binary-smoke-test');
const {connect, signIn, title, fixture, waitFor} = require('./rust-events-tests');

const password = randomUUID(), adminPassword = randomUUID();
const old = {uiTheme:'sepia',darkTheme:true,uiDensity:'large',bookCardView:'list',
    langDefault:'ru,en',limit:50,showGenres:false,showDiscoveryNewest:false,
    startPage:'my-books',bookClickAction:'details',defaultsSet:true};
const errors = [];
const guest = page => page.getByRole('region',{name:'Текущий профиль'});
const toggle = page => page.locator('.profile-page .theme-panel__sync [role=checkbox],.profile-page .theme-panel__sync [role=switch]');
const theme = (page, name) => page.getByRole('group',{name:'Цветовая тема'}).getByRole('button',{name,exact:true}).click();
const check = async(page, values) => {
    await page.waitForFunction(expected => {
        const saved = JSON.parse(localStorage.getItem('vuex') || '{}').settings;
        return Object.keys(expected).every(key => saved?.[key] === expected[key]);
    },values);
};

async function login(page, base, required = false) {
    await page.goto(base+'/#/profile');
    if (!required) {
        const profile = guest(page);
        await profile.getByText('Вы не вошли в профиль').waitFor();
        assert.equal(await profile.locator('h2').innerText(),'Гость');
        assert.equal(await toggle(page).count(),0);
        await profile.getByRole('button',{name:'Войти',exact:true}).click();
    }
    const form = page.getByRole('dialog');
    await form.locator('input[name=username]').fill('user54');
    await form.locator('input[name=password]').fill(password);
    await form.getByRole('button',{name:'OK',exact:true}).click();
    await guest(page).getByText('Reader54',{exact:true}).waitFor();
    await toggle(page).waitFor();
    assert(await page.evaluate(()=>document.documentElement.scrollWidth <= innerWidth+1),'Viewport overflows');
}

async function main() {
    const parent = await fs.realpath(os.tmpdir());
    const dir = await fs.mkdtemp(join(parent,'inpx-ui-sync-'));
    const library = join(dir,'library'), config = join(dir,'config.json');
    let browser, mobileBrowser, uid, id, index;
    try {
        await fixture(library,2);
        await fs.writeFile(config, JSON.stringify({allowAnonymousAccess:true,loggingEnabled:false,
            discovery:{externalSource:'none'},librarySources:[{id:'one',inpx:join(library,'events.inpx'),libDir:library}]}));
        const port = await unusedPort();
        browser = await chromium.launch({headless:true,executablePath:process.env.INPX_CHROMIUM_PATH || undefined});
        const desktop = await browser.newContext({serviceWorkers:'block',viewport:{width:1366,height:850}});
        if (process.env.INPX_MOBILE_CHROMIUM_PATH)
            mobileBrowser = await chromium.launch({headless:true,executablePath:process.env.INPX_MOBILE_CHROMIUM_PATH});
        const phone = await (mobileBrowser || browser).newContext({...devices['Pixel 5'],serviceWorkers:'block',viewport:{width:390,height:844}});
        for (const context of [desktop,phone]) context.setDefaultTimeout(20000);
        for (const [i,host] of ['127.0.0.1','127.0.0.2','127.0.0.1'].entries()) {
            const base = 'http://'+host+':'+port;
            const child = spawn(resolve(process.argv[2]),['--standalone','--config='+config,'--data-dir='+join(dir,'data'),
                '--port='+port,'--host='+host,'--web-bundle='+resolve(process.argv[3]),'--admin-password='+adminPassword],
            {env:{...process.env,INPX_LIBRARY_SOURCES:'',INPX_REQUIRE_AUTH:'false',INPX_AUTH_MODE:'local',
                INPX_ALLOW_ANONYMOUS_ACCESS:String(i!==1),INPX_ADMIN_PASSWORD:adminPassword},windowsHide:true,stdio:'ignore'});
            const exited = once(child,'exit');
            const pages = [];
            async function open(context) {
                const page = await context.newPage();
                pages.push(page);
                page.on('pageerror',e=>errors.push(e.message));
                await page.route('**/*',route=>route.request().url().startsWith(base+'/')?route.continue():route.abort());
                return page;
            }
            let api;
            try {
                await waitFor(()=>fetch(base+'/ready').then(r=>r.json()).catch(()=>null),v=>v?.ready&&!v.updating,'ready',450);
                api = await connect(base);
                if (i===1) assert.deepEqual(api.config.userProfiles,[]);
                if (!i) {
                    const admin = await signIn(api,'admin',adminPassword);
                    const reply = await api.send('create-user-profile',{...admin,profile:{name:'Reader54',login:'user54',password}});
                    id = reply.user?.id;
                    assert(id,reply.error);
                    api.close();
                    api = await connect(base);
                }
                const user = await signIn(api,'user54',password);
                assert.equal(user.userId,id);
                const stat = await fs.stat(join(dir,'data/db/books.redb'));
                index ??= [stat.ino,stat.size,stat.mtimeMs];
                assert.deepEqual([stat.ino,stat.size,stat.mtimeMs],index);
                const book = (await api.send('bookSearch',{...user,query:{title:'='+title,del:'0'}})).found[0]._uid;
                uid ??= book;
                assert.equal(book,uid);
                const fields = {...user,bookUid:uid};
                if (!i) {
                    const current = await api.send('get-reader-state',fields);
                    await api.send('update-reader-progress',{...fields,progress:{percent:0.35,generation:current.progressGeneration,baseRevision:0}});
                }
                assert.equal((await api.send('get-reader-state',fields)).progress.percent,0.35);
                const remote = async()=>(await api.send('get-config',user)).currentUserProfile.uiPreferences;
                const a = await open(desktop);
                if (!i) {
                    await a.addInitScript(settings=>{
                        if (!localStorage.getItem('vuex')) localStorage.setItem('vuex',JSON.stringify({settings}));
                    },{...old,currentUserId:id,discoveryExternalUrl:'https://example.invalid/local'});
                    await login(a,base);
                    await check(a,old);
                    await waitFor(remote,p=>p?.uiTheme==='sepia','legacy migration');
                    const stored = await remote();
                    assert.equal(stored.themeMode,'dark');
                    assert(!('currentUserId' in stored || 'discoveryExternalUrl' in stored));
                    console.log('ok guest, migration, dark mode and local-only fields');
                    const b = await open(phone);
                    await login(b,base);
                    await check(b,old);
                    await b.goto(base+'/');
                    await b.waitForURL('**/#/my-books');
                    await b.goto(base+'/#/profile');
                    await toggle(b).waitFor();
                    await theme(b,'Индиго');
                    await check(a,{uiTheme:'indigo'});
                    await theme(a,'AMOLED');
                    await check(b,{uiTheme:'oled'});
                    console.log('ok desktop and mobile live sync in both directions');
                    await toggle(b).click();
                    await theme(b,'Графит');
                    await theme(a,'Изумруд');
                    await waitFor(remote,p=>p.uiTheme==='emerald','desktop change');
                    // Older clients could persist an unsent edit even in local mode.
                    await b.evaluate(id=>{
                        const key = 'inpx-web-ui-v1:user:'+id;
                        const saved = JSON.parse(localStorage.getItem(key));
                        localStorage.setItem(key,JSON.stringify({...saved,pending:{uiTheme:'sepia'}}));
                    },id);
                    await b.reload();
                    await toggle(b).waitFor();
                    assert.equal(await toggle(b).getAttribute('aria-checked'),'true');
                    await check(b,{uiTheme:'graphite'});
                    await toggle(b).click();
                    await check(b,{uiTheme:'emerald'});
                    assert.equal((await remote()).uiTheme,'emerald');
                    await theme(b,'Индиго');
                    await check(a,{uiTheme:'indigo'});
                    console.log('ok local mode survives reload, remote edits preserved on rejoin');
                } else {
                    await login(a,base,i===1);
                    await check(a,{...old,uiTheme:i===1?'indigo':'oled'});
                    if (i===1) {
                        await theme(a,'AMOLED');
                        await waitFor(remote,p=>p.uiTheme==='oled','change via new IP');
                    }
                    console.log('ok '+host+' after sign-in, same profile, index, book and 35% progress');
                }
                assert.deepEqual(errors,[]);
            } catch (error) {
                console.error('stage',i,errors);
                for (const page of pages) console.error(page.url(),(await page.locator('body').innerText()).slice(0,420),
                    await page.evaluate(()=>{const s=JSON.parse(localStorage.getItem('vuex')||'{}').settings;return [s?.uiTheme,s?.themeMode,s?.uiDensity,s?.limit];}));
                throw error;
            } finally {
                api?.close();
                for (const page of pages) await page.close();
                child.kill();
                await exited;
            }
        }
    } finally {
        await mobileBrowser?.close();
        await browser?.close();
        if (resolve(dir)===await fs.realpath(dir) && dir.startsWith(join(parent,'inpx-ui-sync-')))
            await fs.rm(dir,{recursive:true,force:true,maxRetries:4});
    }
}
main().catch(error=>{console.error(error);process.exitCode=1;});
