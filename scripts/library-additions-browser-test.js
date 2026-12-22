// npm run build:client, then node scripts/library-additions-browser-test.js <inpx-server>
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {join,resolve} = require('node:path');
const {tmpdir} = require('node:os');
const {spawn} = require('node:child_process');
const {once} = require('node:events');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');
const {unusedPort} = require('./binary-smoke-test');
const {connect,signIn,password,waitFor,zip} = require('./rust-events-tests');

async function fixtures(dir) {
    const web = resolve(require('../build/dist-dir'),'tmp/public');
    const files = await fs.readdir(web,{recursive:true,withFileTypes:true});
    const assets = await Promise.all(files.filter(item => item.isFile()).map(async item => {
        const path = join(item.parentPath,item.name);
        return [path.slice(web.length+1).replaceAll('\\','/'),await fs.readFile(path)];
    }));
    await zip(join(dir,'ui.zip'),assets);
    await fs.writeFile(join(dir,'web.json'),JSON.stringify({data:(await fs.readFile(join(dir,'ui.zip'))).toString('base64')}));
    const fb2 = '<FictionBook><description><title-info><book-title>Дюна</book-title><lang>ru</lang></title-info></description>'+
        '<body><section><title><p>Начало</p></title><p>Первое слово. Второе слово. Секрет.</p>'+
        '<p>Длинный текст для проверки позиции чтения.</p>'.repeat(120)+'</section></body></FictionBook>';
    const books = ['ru','en'].map((lang,i)=> ['Герберт,Фрэнк:','sf:','Дюна','',0,i+1,Buffer.byteLength(fb2),i+1,0,'fb2','2026-11-17',lang,0,''].join('\x04'));
    await zip(join(dir,'books.inpx'),[['books.inp',books.join('\n')+'\n']]);
    await zip(join(dir,'books.zip'),[['1.fb2',fb2],['2.fb2',fb2]]);
    await fs.writeFile(join(dir,'config.json'),JSON.stringify({server:{host:'127.0.0.1'},inpxCheckInterval:0,
        allowAnonymousAccess:true,librarySources:[{id:'main',inpx:join(dir,'books.inpx')}]}));
}

async function main() {
    const dir = await fs.mkdtemp(join(tmpdir(),'inpx-library-features-'));
    const errors = [];
    let server, browser, client, page, exit;
    try {
        await fixtures(dir);
        const port = await unusedPort(), base = 'http://127.0.0.1:'+port;
        server = spawn(resolve(process.argv[2]),['--standalone','--port='+port,'--host=127.0.0.1','--data-dir='+join(dir,'data'),
            '--config='+join(dir,'config.json'),'--web-bundle='+join(dir,'web.json'),'--admin-password='+password],
        {windowsHide:true,stdio:'ignore',env:{...process.env,INPX_LIBRARY_SOURCES:'',INPX_REQUIRE_AUTH:'false',
            INPX_AUTH_MODE:'local',INPX_ALLOW_ANONYMOUS_ACCESS:'true',INPX_ADMIN_PASSWORD:password}});
        exit = once(server,'exit');
        await waitFor(()=>fetch(base+'/ready').then(r=>r.ok).catch(()=>false),Boolean,'Server not ready',400);
        client = await connect(base);
        const user = await signIn(client);
        const send = (action, data) => client.send(action,{...user,...data});
        const books = (await send('bookSearch',{query:{title:'=Дюна',del:0}})).found;
        assert.equal(books.length,2);
        const uid = books[0]._uid;
        const progress = await send('update-reader-progress',{bookUid:uid,progress:{percent:0.25}});
        assert(!progress.error,progress.error);
        const editions = await send('get-editions',{bookUid:uid});
        assert.equal(editions.items.find(item => item.uid === uid).percent,0.25);
        assert.equal(editions.items.find(item => item.uid === books[1]._uid).percent,undefined);
        if (process.env.INPX_TEST_REMOTE_REVIEWS === '1') {
            for (const provider of ['fantlab','litres']) {
                const params = {bookUid:uid,provider};
                const res = await send('external-reviews',params);
                assert(res.items?.length,res.error || 'No results '+provider);
                const work = res.items.find(item => item.author?.includes('Герберт')) || res.items[0];
                const reply = await send('external-reviews',{...params,workId:work.id});
                assert(Array.isArray(reply.items),reply.error);
                console.log(provider,'matches',res.items.length,'reviews',reply.items.length);
            }
        }
        browser = await chromium.launch({headless:true,executablePath:process.env.INPX_CHROMIUM_PATH || undefined});
        page = await browser.newPage({serviceWorkers:'block'});
        page.setDefaultTimeout(9000);
        page.on('pageerror',error=>errors.push(error.message));
        const button = name => page.getByRole('button',{name,exact:true});
        await page.goto(base+'/#/profile');
        await page.getByRole('region',{name:'Текущий профиль'}).getByRole('button',{name:'Войти',exact:true}).click();
        const dialog = page.getByRole('dialog');
        await dialog.locator('input[name=username]').fill('admin');
        await dialog.locator('input[name=password]').fill(password);
        await dialog.getByRole('button',{name:'OK', exact:true}).click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        await page.goto(base+'/#/book?bookUid='+encodeURIComponent(uid));
        await page.getByText('Издания',{exact:true}).first().click();
        const options = page.locator('.book-sources .source-row');
        await options.nth(1).waitFor();
        await options.getByRole('button',{name:'Открыть'}).click();
        await page.waitForURL(url=>url.hash.includes(encodeURIComponent(books[1]._uid)) || decodeURIComponent(url.hash).includes(books[1]._uid));
        await page.getByText('Отзывы и оценки',{exact:true}).first().click();
        await button('FantLab').waitFor();
        await button('ЛитРес').waitFor();
        console.log('Editions and review actions OK');
        await page.goto(base+'/#/my-books');
        await button('Управление полками').click();
        await button('Подборки и история чтения').click();
        await page.getByRole('button',{name:/Романы.*Хьюго/}).click();
        await button('К выбору').waitFor();
        const dune = page.locator('.collection-item').filter({hasText:'Дюна'});
        assert.equal(await dune.locator('option').count(),3);
        assert.equal(await dune.locator('select').inputValue(),'');
        await button('К выбору').click();
        console.log('Collection matched both editions, no automatic selection');
        await page.locator('.collection-import input[type=file]').setInputFiles({
            name:'Reading.csv', mimeType:'text/csv',buffer:Buffer.from('Title,Author,Exclusive Shelf\nДюна,Герберт,read')});
        const select = page.locator('.collection-item select');
        await select.waitFor();
        assert.equal(await select.inputValue(),'');
        await select.selectOption(uid);
        await button('Добавить на полки').click();
        await page.locator('.collection-import').waitFor({state:'hidden'});
        const after = await send('get-reader-state',{bookUid:uid});
        assert.equal(after.progress.percent,0.25);
        const download = page.waitForEvent('download');
        await button('INPX').first().click();
        const file = await download;
        assert.equal(file.suggestedFilename(),'shelf.inpx.zip');
        assert.equal(await file.failure(),null);
        console.log('CSV preview, import and download OK');
        await page.keyboard.press('Escape');
        await page.goto(base+'/#/reader?bookUid='+encodeURIComponent(books[1]._uid));
        const p = page.locator('.reader-html p').filter({hasText:'Первое слово'}).first();
        const selectWord = () => p.evaluate(el=>{
            const text = el.firstChild;
            const start = text.nodeValue.lastIndexOf('слово');
            const selection = window.getSelection();
            selection.setBaseAndExtent(text,start,text,start+5);
        });
        await selectWord();
        await button('Упоминания ранее').click();
        const hit = page.locator('.earlier-hit');
        assert.doesNotMatch(await hit.innerText(),/Секрет/);
        await hit.click();
        await hit.waitFor({state:'hidden'});
        await selectWord();
        await button('Словарь и перевод').click();
        const idx = Buffer.alloc(8);
        idx.writeUInt32BE(4,4);
        await page.locator('.lookup-files input').setInputFiles([
            ['demo.ifo','bookname=Test\nsametypesequence=m\nwordcount=1\n'],
            ['demo.idx',Buffer.concat([Buffer.from('слово\0'),idx])],['demo.dict','word'],
        ].map(([name,value])=>({name,mimeType:'application/octet-stream',buffer:Buffer.from(value)})));
        await page.locator('.lookup-answer').filter({hasText:'word'}).waitFor();
        await page.locator('.selection-lookup').getByRole('button',{name:'Закрыть'}).click();
        await page.locator('.selection-lookup').waitFor({state:'hidden'});
        await page.setViewportSize({width:360,height:800});
        await selectWord();
        const toolbar = page.locator('.reader-selection-toolbar');
        await toolbar.waitFor();
        assert(await toolbar.evaluate(el=>el.scrollWidth <= el.clientWidth && el.getBoundingClientRect().right <= innerWidth));
        for (const name of ['Упоминания ранее', 'Словарь и перевод'])
            await button(name).locator('svg').waitFor({state:'visible'});
        await button('Словарь и перевод').click();
        await page.locator('.lookup-answer').filter({hasText:'word'}).waitFor();
        await button('Удалить словарь').click();
        await page.locator('.lookup-answer').waitFor({state:'hidden'});
        console.log('Earlier mentions and offline dictionary OK');
        assert.deepEqual(errors,[]);
    } catch (e) {
        console.error(errors, page && (await page.locator('body').innerText()).slice(-800));
        throw e;
    } finally {
        client?.close();
        await browser?.close();
        if (server && server.exitCode === null) server.kill();
        await exit;
        await fs.rm(dir,{recursive:true,force:true});
    }
}
main().catch(e=>{console.error(e);process.exitCode=1;});
