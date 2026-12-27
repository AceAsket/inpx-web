// Optional: node scripts/rust-standalone-tests.js <packaged server> --audio-player-browser
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {join,dirname} = require('node:path');
const {createServer} = require('node:http');
const {once} = require('node:events');
const {contrastRatio, minWcagRatio, rgbToHex} = require('../shared/UiThemes');
const {chromium} = require(process.env.INPX_PLAYWRIGHT_MODULE || 'playwright');

// MPEG-1 Layer III frames with zeroed side information and no audio samples.
function silence() {
    const frame = Buffer.alloc(417);
    frame.set([0xff,0xfb,0x90,0x64]);
    return Buffer.concat(Array(920).fill(frame));
}

async function checkReaderPalette(player, scheme) {
    const palette = await player.evaluate(panel=>{
        const reader = document.querySelector('.reader-page');
        const style = getComputedStyle(panel);
        const play = getComputedStyle(panel.querySelector('.ga-play'));
        const field = panel.querySelector('select');
        // Resolve hex, HSL and custom properties to the browser's computed colors.
        const probe = document.createElement('span');
        probe.style.cssText = 'background:var(--reader-surface);color:var(--reader-text);border-color:var(--reader-accent)';
        reader.append(probe);
        const {backgroundColor,color,borderTopColor} = getComputedStyle(probe);
        probe.remove();
        const playColors = [[play.color,play.backgroundColor]];
        if (reader.classList.contains('reader-theme-eink') && CSS.supports('color','contrast-color(black)')) {
            // A CSS accent can resolve to light ink without changing the theme name.
            const original = panel.style.getPropertyValue('--reader-accent');
            panel.style.setProperty('--reader-accent','var(--reader-surface)');
            playColors.push([play.color,play.backgroundColor]);
            panel.style.setProperty('--reader-accent',original);
            // Simulate a browser that skips the contrast-color() rule.
            panel.style.setProperty('--ga-contrast','initial');
            playColors.push([play.color,play.backgroundColor]);
            panel.style.removeProperty('--ga-contrast');
        }
        return {
            playColors,
            scheme:style.colorScheme,
            actual:[style.backgroundColor,style.color,play.backgroundColor,field && getComputedStyle(field).backgroundColor],
            expected:[backgroundColor,color,borderTopColor,field && backgroundColor],
        };
    });
    assert.deepEqual(palette.actual,palette.expected,'Player and voice controls match the reader palette');
    assert.equal(palette.scheme,scheme);
    for (const colors of palette.playColors) {
        const hex = colors.map(value=>{
            const [r,g,b] = value.match(/\d+/g).map(Number);
            return rgbToHex({r,g,b});
        });
        assert(contrastRatio(...hex)>=minWcagRatio,'Play icon contrast for '+colors);
    }
}

module.exports = async function verifyGlobalAudio(binary,root,{start,zip,scannedPdf}) {
    const library = join(root,'player.inpx'), config = join(root,'config.json');
    const sound = silence();
    const paragraph = '<p>Здесь начинается история далёкой экспедиции. Корабль миновал пролив и вышел в открытое море.</p>';
    const book = title => '<FictionBook><description><title-info><book-title>'+title+'</book-title><lang>ru</lang></title-info></description>'+
        '<body><section><title><p>Море</p></title>'+paragraph.repeat(30)+'</section><section><title><p>Остров</p></title>'+paragraph.repeat(24)+'</section></body></FictionBook>';
    const titles = ['Экспедиция','Атлас','Рассказ','Дневник'];
    const entries = [['1.fb2',book(titles[0])],['2.pdf',scannedPdf()],['3.mp3',sound],['4.fb2',book(titles[3])]];
    const rows = entries.map(([name,data],i)=>{
        const [id,ext] = name.split('.');
        return ['Иванов,Павел:','prose:',titles[i],'','0',id,Buffer.byteLength(data),id,0,ext,'2026-12-24','ru','0',''].join('\x04')+'\n';
    });
    await fs.writeFile(library,await zip([['collection.info','Audio'],['player.inp',rows.join('')]]));
    await fs.writeFile(join(root,'player.zip'),await zip(entries));
    await fs.writeFile(config,JSON.stringify({server:{host:'127.0.0.1',root:'/library'},librarySources:[{id:'audio',inpx:library}]}));
    let calls = 0;
    const mock = createServer((req,res)=>{
        req.resume();
        if (req.url!=='/v1/audio/speech') return res.writeHead(404).end();
        calls++;
        res.writeHead(200,{'content-type':'audio/mpeg'}).end(sound);
    });
    mock.listen(0,'127.0.0.1');
    await once(mock,'listening');
    let server, browser, page;
    const errors = [];
    const screenshot = async name=>{
        if (process.env.INPX_ARTIFACT_DIR) await page.screenshot({path:join(process.env.INPX_ARTIFACT_DIR,'ga-'+name+'.png')});
    };
    try {
        server = await start(binary,['--standalone','--data-dir='+join(root,'data'),'--config='+config,
            '--web-bundle='+join(dirname(binary),'bin','public.json'),'--admin-password=fixture-admin'],{
            INPX_TTS_ENABLED:'true',INPX_TTS_PROVIDER:'openai',INPX_TTS_URL:'http://127.0.0.1:'+mock.address().port,
            INPX_TTS_MODEL:'test',INPX_TTS_VOICES:'test-ru,test-en',
        });
        browser = await chromium.launch({executablePath:process.env.INPX_CHROMIUM_PATH || undefined,headless:true});
        page = await browser.newPage({viewport:{width:1280,height:840},colorScheme:'dark'});
        page.setDefaultTimeout(14000);
        page.on('pageerror',err=>{errors.push(err.message); console.error(err.message);});
        await page.addInitScript(()=>{
            if (!localStorage.getItem('vuex')) localStorage.setItem('vuex',JSON.stringify({settings:{themeMode:'auto',defaultsSet:true}}));
            const synth = new EventTarget();
            synth.getVoices = ()=>[];
            synth.speak = phrase=>{ window.spokenPhrase = phrase; phrase.onstart?.(); };
            synth.cancel = ()=>{ window.spokenPhrase = null; };
            Object.defineProperty(window,'speechSynthesis',{value:synth});
            Object.defineProperty(window,'SpeechSynthesisUtterance',{value:class {constructor(text) {this.text = text;}}});
        });
        const base = server.url+'/library/#';
        const button = name=>page.getByRole('button',{name,exact:true});
        const player = page.locator('.global-audio');
        const control = name=>player.getByRole('button',{name,exact:true});
        const card = title=>page.locator('.library-result-card').filter({has:page.getByText(title,{exact:true})});
        const audio = page.locator('.reader-audio audio').first();
        const active = () => page.waitForFunction(()=>{
            const a = document.querySelector('.reader-audio audio');
            return a && !a.paused && a.currentTime>.1 && a.duration>10;
        });
        const files = ['Первая часть.mp3','Вторая часть.mp3'].map(name=>join(root,name));
        for (const file of files) await fs.writeFile(file,sound);
        await page.goto(base+'/books');
        await button('Открыть аудиоплеер').click();
        await player.locator('input[type=file]').setInputFiles(files);
        await active();
        await screenshot('file');
        const timer = player.getByRole('combobox',{name:'Таймер сна'});
        await timer.selectOption('30');
        await player.getByRole('combobox',{name:'Скорость'}).selectOption('1.25');
        await control('Очередь воспроизведения').click();
        await player.getByText('Вторая часть.mp3').waitFor();
        await screenshot('queue');
        await player.locator('.ga-select').filter({hasText:'Вторая часть.mp3'}).click();
        await active();
        assert.equal(await audio.evaluate(a=>a.playbackRate),1,'A new file selected in the queue starts at normal speed');
        await control('Очередь воспроизведения').click();
        await player.locator('.ga-select').filter({hasText:'Первая часть.mp3'}).click();
        await active();
        assert.equal(await audio.evaluate(a=>a.playbackRate),1.25,'Manual selection restores the speed saved for that file');
        await control('Свернуть плеер').click();
        const retained = await audio.elementHandle();
        await page.goto(base+'/profile');
        await page.locator('.profile-page').waitFor();
        assert(await retained.evaluate(a=>a.isConnected && !a.paused));
        await page.goto(base+'/books');
        await card('Атлас').getByRole('button',{name:'Читать',exact:true}).click();
        await page.locator('.scan-sheet canvas').waitFor();
        assert(await retained.evaluate(a=>a.isConnected && !a.paused));
        await page.setViewportSize({width:390,height:844});
        await screenshot('scan');
        await control('Пауза').click();
        assert(await retained.evaluate(a=>a.paused));
        await control('Воспроизвести').click();
        await audio.evaluate(a=>{a.currentTime=a.duration-.3;});
        await player.getByText('Вторая часть.mp3',{exact:true}).first().waitFor();
        await active();
        assert.equal(await audio.evaluate(a=>a.playbackRate),1.25);
        await player.locator('.ga-info').click();
        assert.equal(await timer.inputValue(),'30');
        await audio.evaluate(a=>{a.currentTime=8;});
        await control('Свернуть плеер').click();
        assert.equal(calls,0);
        await page.goto(base+'/books');
        await card('Рассказ').waitFor();
        await screenshot('mobile');
        await control('Закрыть и остановить озвучку').click();
        await player.waitFor({state:'hidden'});
        assert(await retained.evaluate(a=>a.paused && !a.getAttribute('src')));
        await button('Открыть аудиоплеер').click();
        await player.locator('input[type=file]').setInputFiles(files[1]);
        await active();
        assert(await audio.evaluate(a=>a.currentTime>=8 && a.playbackRate===1.25));
        await control('Закрыть и остановить озвучку').click();
        await page.setViewportSize({width:1280,height:840});
        await page.goto(base+'/profile');
        await page.getByRole('region',{name:'Текущий профиль'}).getByRole('button',{name:'Войти',exact:true}).click();
        await page.getByRole('textbox',{name:'Логин',exact:true}).fill('admin');
        await page.getByRole('textbox',{name:'Пароль',exact:true}).fill('fixture-admin');
        await button('OK').click();
        await page.locator('.profile-bottom .profile-logout').waitFor();
        await page.goto(base+'/books');
        await card('Рассказ').locator('.library-result-card__title').click();
        const recording = page.waitForResponse(response=>response.request().resourceType()==='media' &&
            response.url().includes('/book/') && response.status()===206);
        await button('Слушать').click();
        await active();
        assert.equal((await recording).headers()['content-type'],'audio/mpeg');
        await control('Вперёд на 15 секунд').click();
        await page.waitForFunction(()=>document.querySelector('.reader-audio audio').currentTime>=15);
        await control('Пауза').click();
        await control('Закрыть и остановить озвучку').click();
        await card('Рассказ').locator('.library-result-card__title').click();
        await button('Слушать').click();
        await active();
        assert(await audio.evaluate(a=>a.currentTime>=15 && a.seekable.length>0));
        await control('Закрыть и остановить озвучку').click();
        await card('Дневник').locator('.library-result-card__title').click();
        await button('Слушать').click();
        await active();
        await player.getByRole('combobox',{name:'Озвучка',exact:true}).selectOption('book');
        await control('Создать аудиокнигу').click();
        await active();
        await player.getByText('Вся книга',{exact:true}).waitFor();
        await control('Закрыть и остановить озвучку').click();
        await page.locator('.library-shell__news').click();
        await page.locator('.inbox-row').filter({hasText:'Озвучка книги готова'}).getByRole('button',{name:'Слушать'}).click();
        await active();
        await page.locator('.inbox').waitFor({state:'hidden'});
        await page.locator('body.body--dark').waitFor();
        const libraryBackground = await player.evaluate(el=>getComputedStyle(el).backgroundColor);
        await control('Закрыть и остановить озвучку').click();
        await card('Экспедиция').getByRole('button',{name:'Читать',exact:true}).click();
        const settings = page.locator('.reader-toolbar .la-sliders-h').first();
        const theme = name=>page.locator('.reader-theme-switch--themes').getByRole('button',{name,exact:true});
        await settings.click();
        await theme('Сепия').click();
        await page.locator('.reader-page.reader-theme-sepia').waitFor();
        await settings.click();
        await button('Озвучка книги').click();
        await control('Подготовить и слушать').waitFor();
        await checkReaderPalette(player,'light');
        await control('Подготовить и слушать').click();
        await active();
        assert(calls>0);
        await page.locator('.reader-audio-options select').nth(1).selectOption('1.5');
        await audio.evaluate(a=>{a.currentTime=5;});
        await screenshot('speech');
        const spoken = await audio.elementHandle();
        await page.goto(base+'/books');
        await card('Дневник').waitFor();
        assert.equal(await player.evaluate(el=>getComputedStyle(el).backgroundColor),libraryBackground);
        assert(await spoken.evaluate(a=>a.isConnected && !a.paused && a.currentTime>=5 && a.playbackRate===1.5));
        assert.equal(await page.evaluate(()=>navigator.mediaSession.playbackState),'playing');
        await screenshot('desktop');
        await audio.evaluate(a=>{a.currentTime=a.duration-.3;});
        await player.locator('.ga-caption').getByText(/Фрагмент 2 /).waitFor();
        await active();
        assert(await spoken.evaluate(a=>a.isConnected && a.playbackRate===1.5));
        await card('Дневник').locator('.library-result-card__title').click();
        await button('В очередь').click();
        await player.getByText('Дневник').waitFor();
        await control('К плееру').click();
        await control('Читать отсюда').click();
        await page.locator('.reader-page.reader-theme-sepia .reader-scroll').waitFor();
        await page.locator('.global-audio--mini').waitFor();
        await checkReaderPalette(player,'light');
        await settings.click();
        for (const [name,scheme] of [['Тёмная','dark'],['Светлая','light'],['AMOLED','dark'],['eink','light'],['Тёплая ночь','dark']]) {
            await theme(name).click();
            await checkReaderPalette(player,scheme);
        }
        await settings.click();
        assert(await spoken.evaluate(a=>a.paused));
        await control('Воспроизвести').click();
        await active();
        await player.locator('.ga-info').click();
        await control('Очередь воспроизведения').click();
        await player.locator('.ga-queue').waitFor();
        await checkReaderPalette(player,'dark');
        await control('К плееру').click();
        await control('Голоса устройства').click();
        await control('Воспроизвести').click();
        await page.waitForFunction(()=>window.spokenPhrase?.text);
        await checkReaderPalette(player,'dark');
        assert(await spoken.evaluate(a=>a.paused && !a.getAttribute('src')));
        await screenshot('device');
        await page.goto(base+'/profile');
        await page.locator('.profile-bottom .profile-logout').waitFor();
        assert(await page.evaluate(()=>!!window.spokenPhrase?.text));
        await control('Пауза').click();
        assert.equal(await page.evaluate(()=>window.spokenPhrase),null);
        await control('Воспроизвести').click();
        await page.waitForFunction(()=>window.spokenPhrase?.text);
        await page.locator('.profile-bottom .profile-logout').click();
        await player.waitFor({state:'hidden'});
        assert.equal(await page.evaluate(()=>!!window.spokenPhrase),false);
        assert.equal(await page.evaluate(()=>navigator.mediaSession.metadata),null);
        assert.deepEqual(errors,[]);
        console.log('ok global audio files, queue advance, library MP3, PDF, TTS, navigation, Media Session, return to reader and logout');
    } catch (error) {
        if (page) {
            await screenshot('error');
            console.error((await page.locator('body').innerText()).slice(-900));
        }
        throw error;
    } finally { await browser?.close(); await server?.stop(); mock.close(); }
};
