// node scripts/rust-standalone-tests.js <packaged server> --scan-reader-browser
const assert = require('node:assert/strict');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');

module.exports = async function verifyScanReader(url, publications) {
    const browser = await chromium.launch({executablePath:process.env.INPX_CHROMIUM_PATH || undefined,headless:true});
    const page = await browser.newPage({viewport:{width:1250,height:840}});
    page.setDefaultTimeout(18000);
    const errors = [], ranges = [];
    page.on('pageerror',error=>errors.push(error.message));
    page.on('response',response=>{
        if (response.url().includes('scan=pdf') && response.status()===206) ranges.push(response.url());
    });
    const button = name=>page.getByRole('button',{name,exact:true});
    const sheet = n=>page.locator('.scan-sheet[aria-label="Страница '+n+'"] canvas');
    const capture = async name=>{
        if (process.env.INPX_READER_SCREENSHOTS)
            await page.screenshot({path:require('node:path').join(process.env.INPX_READER_SCREENSHOTS,'sread-'+name+'.png')});
    };
    const navigate = async n=>{
        const book = publications.find(b=>b.metadata.title.match(/\d+/)[0]===String(n));
        const uid = new URL(book.images[0].href,url).searchParams.get('uid');
        await page.goto(url+'/reader/#/reader?bookUid='+encodeURIComponent(uid));
        await page.locator('.scan-title strong').filter({hasText:'Scanned '+n}).waitFor();
    };
    const open = async n=>{
        await navigate(n);
        await sheet(1).waitFor();
    };
    try {
        await page.goto(url+'/reader/#/profile');
        await page.getByRole('region',{name:'Текущий профиль'}).getByRole('button',{name:'Войти',exact:true}).click();
        await page.getByRole('textbox',{name:'Логин',exact:true}).fill('admin');
        await page.getByRole('textbox',{name:'Пароль',exact:true}).fill('fixture-admin');
        await button('OK').click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        await page.goto(url+'/reader/#/books');
        const pdfCard = page.locator('.library-result-card').filter({has:page.getByText('Scanned 2',{exact:true})});
        await pdfCard.getByRole('button',{name:'Читать',exact:true}).click();
        await sheet(1).waitFor();
        await capture('pdf');
        assert.equal(await page.locator('.scan-header button:not(:has(svg))').count(),0);
        await button('Перейти по ссылке в книге').click();
        await sheet(2).waitFor();
        await page.keyboard.press('p');
        await sheet(1).waitFor();
        await button('Оглавление').click();
        await page.getByText('Second page').click();
        await sheet(2).waitFor();
        const label = await page.locator('.scan-text span').first().boundingBox();
        assert(label.height>label.width,'the PDF rotation also applies to the selectable text');
        await button('Поиск').click();
        await page.getByLabel('Поиск по тексту').fill('hello');
        await button('Найти').click();
        await page.locator('.scan-panel .scan-link').nth(1).waitFor();
        await button('Закрыть').click();
        await page.locator('.scan-text span').first().evaluate(span=>{
            const range = document.createRange();
            range.selectNodeContents(span);
            getSelection().removeAllRanges();
            getSelection().addRange(range);
        });
        await page.locator('.scan-quote').click();
        assert.equal(await page.getByText(/Без активного профиля/).count(),0);
        await page.getByLabel('Заметка',{exact:true}).fill('test note');
        await button('Сохранить').click();
        await page.locator('.scan-mark').waitFor();
        await capture('bookmark');
        await page.waitForTimeout(1000);
        await page.reload();
        await sheet(2).waitFor();
        await button('Закладки').click();
        await page.getByText('test note').waitFor();
        assert.equal(await page.locator('.scan-mark blockquote').innerText(),'Hello scan');
        assert.equal(await page.evaluate(()=>CSS.highlights.get('scan-marks')?.size),1);
        await button('Закрыть').click();
        await button('Вид').click();
        await page.getByText('Разворот',{exact:true}).click();
        await page.getByText('Обложка отдельно').click();
        await sheet(1).waitFor();
        assert.equal(await page.locator('.scan-sheet').count(),2);
        await capture('pair');
        await button('Закрыть').click();
        await open(1);
        await page.keyboard.press('PageDown');
        await sheet(2).waitFor();
        assert(await sheet(2).evaluate(canvas=>canvas.width>canvas.height));
        await open(3);
        await page.locator('.scan-text span').filter({hasText:'Пример'}).waitFor();
        await page.keyboard.press('Control+f');
        await page.getByLabel('Поиск по тексту').fill('пример');
        await button('Найти').click();
        await page.locator('.scan-panel .scan-link').click();
        assert.equal(await page.evaluate(()=>CSS.highlights.get('scan-matches')?.size),1);
        await page.setViewportSize({width:390,height:844});
        await open(8);
        await capture('mobile');
        await button('Следующая страница').click();
        await sheet(2).waitFor();
        await open(9);
        await button('Вид').click();
        await page.getByText('Повернуть на 90°').click();
        await page.getByText('Ночной режим').click();
        await capture('night');
        await button('Закрыть').click();
        await page.waitForFunction(()=>document.querySelector('.scan-surface').style.transform.includes('rotate(90deg)'));
        assert(await page.locator('.scan-night').count());
        await button('Назад').click();
        await page.locator('.scan-title strong').filter({hasText:'Scanned 8'}).waitFor();
        await sheet(2).waitFor();
        await button('Предыдущая страница').click();
        await sheet(1).waitFor();
        await button('Вид').click();
        await page.getByText('Обрезать пустые поля').click();
        await button('Ширина').click();
        await button('Закрыть').click();
        await page.waitForFunction(()=>document.querySelector('.scan-sheet').clientWidth>=360);
        await button('Вид').click();
        await button('Увеличить').click();
        await button('Закрыть').click();
        await page.waitForFunction(()=>document.querySelector('.scan-viewport').scrollWidth>390);
        if (process.env.INPX_TEST_MUTOOL) {
            await navigate(12);
            await button('Отмена').click();
            await button('Повторить').click();
            await page.getByLabel('Пароль документа').fill('reader');
            await button('Открыть').click();
            await sheet(1).waitFor();
            console.log('ok protected PDF cancellation and retry');
        }
        await page.goto(url+'/reader/#/books');
        await page.locator('.library-result-card').filter({has:page.getByText('Scanned 10',{exact:true})})
            .getByRole('button',{name:'Читать',exact:true}).click();
        await page.getByText('В ZIP не найден доступный PDF или DjVu.').waitFor();
        assert(ranges.length);
        assert.deepEqual(errors,[]);
        console.log('ok browser PDF and DjVu, ZIP, bookmarks, resume, outline, search and mobile');
    } catch (error) {
        console.error(errors,(await page.locator('body').innerText()).slice(0,650));
        await capture('error');
        throw error;
    } finally { await browser.close(); }
};
