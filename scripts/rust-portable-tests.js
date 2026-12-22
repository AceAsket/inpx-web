// Run from outside the application directory, including after a real copy.
// Supplying a second temporary root allows the same test to cross volumes.
const assert = require('node:assert/strict');
const fs = require('node:fs/promises');
const {randomBytes,createHash} = require('node:crypto');
const {join,resolve,dirname,relative,sep} = require('node:path');
const {fixture,connect,signIn,waitFor} = require('./rust-events-tests');

async function fingerprint(dir) {
    const db = join(dir,'inpx-web','.inpx-web','db');
    const files = ['catalogue.json','books-store.json','books.redb','lookup.redb'];
    const hashes = {};
    for (const file of files) hashes[file] = createHash('sha256').update(await fs.readFile(join(db,file))).digest('hex');
    return hashes;
}

async function verifyPortable(binary, root, {start,bundle}, destination = root) {
    const password = randomBytes(20).toString('hex');
    const secret = randomBytes(20).toString('hex');
    const program = process.platform==='win32'?'inpx-web.exe':'inpx-web';
    for (const scenario of ['new','legacy','upgrade']) {
        const legacy = scenario!=='new';
        const upgrade = scenario==='upgrade';
        const original = await fs.mkdtemp(join(root,'disk A '));
        const copy = await fs.mkdtemp(join(destination,'диск Б '));
        const app = dir=>join(dir,'inpx-web');
        const data = dir=>join(app(dir),'.inpx-web');
        const books = dir=>join(dir,'LibFlib','lib.flib');
        const inpx = dir=>join(dir,'LibFlib','fb2_local.inpx');
        async function library(dir,count) {
            await fixture(books(dir),count);
            await fs.rename(join(books(dir),'events.inpx'),inpx(dir));
        }
        const config = dir=>join(data(dir),'config.json');
        const loose = dir=>join(dir,'Отдельные книги');
        const archive = dir=>join(books(dir),'events.zip');
        const looseFile = dir=>join(loose(dir),'book.fb2');
        const fractional = 1700000001.123456;
        await fs.mkdir(join(app(original),'bin'),{recursive:true});
        await fs.copyFile(binary,join(app(original),program));
        await bundle(join(app(original),'bin','public.json'));
        await library(original,1);
        await fs.utimes(archive(original),fractional,fractional);
        if (legacy) {
            await fs.mkdir(data(original));
            await fs.mkdir(loose(original));
            const file = join(loose(original),'book.fb2');
            await fs.writeFile(file,'<FictionBook><description><title-info><book-title>Лесные истории</book-title>'+
                '<lang>ru</lang></title-info></description><body><section><p>Текст из папки.</p></section></body></FictionBook>');
            // A direct legacy copy has no stored checksums yet. The upgrade
            // scenario prepares them on the original volume before copying.
            const stamp = upgrade ? fractional : 1700000000;
            await fs.utimes(file,stamp,stamp);
            await fs.writeFile(config(original),JSON.stringify({dataDir:data(original),
                kindlingPath:join(app(original),'kindling'),
                converterPaths:{mutool:[join(app(original),'bin','mutool')],fbc:join(app(original),'bin','fbc')},
                librarySources:[{id:'one',name:'Перенос',libDir:books(original),inpx:inpx(original)},
                    {id:'two',name:'Папка',type:'folder',libDir:loose(original)}]}));
        }

        let id,uid,folderUid,listId,bookmark,progress;
        async function run(dir,phase) {
            const first = phase==='initial';
            const args = ['--host=127.0.0.1'];
            if (first) args.push('--admin-password='+password);
            if (phase==='explicit') args.push('--config='+config(dir));
            else if (phase!=='restart' && (!legacy || !first)) args.push('--portable');
            if (!legacy && first) {
                args.push('--lib-dir='+relative(app(dir),books(dir)),'--inpx='+relative(app(dir),inpx(dir)));
            }
            const server = await start(join(app(dir),program),args);
            let client;
            try {
                await waitFor(async()=>(await fetch(server.url+'/ready')).json(),
                    r=>r.ready&&!r.updating,'portable index');
                client = await connect(server.url);
                const admin = await signIn(client,'admin',password);
                const cfg = await client.send('get-config',admin);
                assert.equal(resolve(cfg.adminLaunch.dataDir),resolve(data(dir)));
                if (!legacy || !first) assert.equal(cfg.adminLaunch.portable,true);
                if (scenario!=='legacy' && phase!=='changed') {
                    if (first) await client.send('start-isbn-index',admin);
                    await waitFor(async()=>(await client.send('get-background-tasks',admin)).isbnIndex,
                        status=>status?.state==='ready' && status.found>0,'portable ISBN');
                }
                if (phase==='restore') {
                    const backup = await client.send('create-admin-backup',admin);
                    assert(backup.link,backup.error);
                    const response = await fetch(server.url+backup.link,{headers:{cookie:client.cookie}});
                    assert.equal(response.status,200);
                    const input = {contentBase64:Buffer.from(await response.arrayBuffer()).toString('base64')};
                    const preview = await client.send('preview-admin-backup',{...admin,data:input});
                    assert(preview.fingerprint,preview.error);
                    const restored = await client.send('import-admin-backup',{...admin,
                        data:{...input,fingerprint:preview.fingerprint}});
                    assert(restored.success,restored.error);
                    assert.equal(JSON.parse(await fs.readFile(config(dir),'utf8')).dataDir,'.inpx-web');
                }
                if (first) {
                    const created = await client.send('create-user-profile',{...admin,
                        profile:{name:'Reader',login:'portable-reader',password:secret}});
                    assert(created.user?.id,created.error);
                    id = created.user.id;
                }
                client.close();
                client = await connect(server.url);
                const user = await signIn(client,'portable-reader',secret);
                assert.equal(user.userId,id);
                const call = (action,payload)=>client.send(action,{...user,...payload});
                async function readBook(bookUid,expected) {
                    const response = await fetch(server.url+'/reader-book?uid='+encodeURIComponent(bookUid),
                        {headers:{cookie:client.cookie,'x-inpx-profile-token':user.profileAccessToken}});
                    assert.equal(response.status,200);
                    const {bookInfo} = await response.json();
                    assert.equal(bookInfo.book._uid,bookUid);
                    assert(JSON.stringify(bookInfo.fb2).includes(expected));
                }
                const result = await call('bookSearch',{query:{title:'Книга проверки',del:'0',limit:10}});
                assert(result.found?.length,result.error);
                if (first) uid = result.found[0]._uid;
                assert.equal(result.found[0]._uid,uid);
                const book = {bookUid:uid};
                const card = await call('get-book-info',{...book,card:true,lazyExtras:true});
                assert(card.bookInfo?.fb2,card.error);
                await readBook(uid,'Текст для проверки синхронизации.');
                if (legacy) {
                    const folder = await call('bookSearch',{query:{title:'Лесные истории',del:'0',limit:10}});
                    assert.equal(folder.totalFound,1,folder.error);
                    if (first) folderUid = folder.found[0]._uid;
                    assert.equal(folder.found[0]._uid,folderUid);
                    await readBook(folderUid,'Текст из папки.');
                    const folderBook = {bookUid:folderUid};
                    if (first) {
                        const state = await call('get-reader-state',folderBook);
                        await call('update-reader-progress',{...folderBook,
                            progress:{percent:0.72,generation:state.progressGeneration,baseRevision:0}});
                    }
                    assert.equal((await call('get-reader-state',folderBook)).progress?.percent,0.72);
                }
                if (first) {
                    const state = await call('get-reader-state',book);
                    const saved = await call('update-reader-progress',{...book,
                        progress:{percent:0.35,generation:state.progressGeneration,baseRevision:0}});
                    assert.equal(saved.progress?.percent,0.35,saved.error);
                    const mark = await call('add-reader-bookmark',{...book,bookmark:{title:'Тест',percent:0.35}});
                    assert.equal(mark.bookmarks?.length,1,mark.error);
                    bookmark = mark.bookmarks[0];
                    const added = await call('create-reading-list',{name:'Перенос'});
                    assert(added.list?.id,added.error);
                    listId = added.list.id;
                    assert.equal((await call('update-reading-list-book',{...book,listId,enabled:true})).list.bookCount,1);
                }
                const reading = await call('get-reader-state',book);
                assert.equal(reading.progress?.percent,0.35);
                if (first) progress = reading.progress;
                // Import advances the sync generation to reject pre-restore writes.
                if (phase==='restore') progress = {...progress,generation:progress.generation+1};
                assert.deepEqual(reading.progress,progress);
                assert.deepEqual(reading.bookmarks,[bookmark]);
                assert.equal((await call('get-reading-list',{listId})).books[0]._uid,uid);
                if (phase==='changed') {
                    await waitFor(async()=>JSON.parse(await fs.readFile(join(data(dir),'db','catalogue.json'),'utf8')),
                        r=>r.stats.bookCountAll===(legacy?4:3) && r.indexUpdate.recordsChanged===1,'changed INPX');
                }
                if (!first && phase!=='changed') {
                    assert.doesNotMatch(server.output(),/phase=start|Индекс \[ready/);
                }
                console.log('ok portable',scenario,phase,
                    'user, login, UID, card, reader HTTP, progress 35%, bookmark, shelf');
            } finally {client?.close();await server.stop();}
        }
        await run(original,'initial');
        const before = await fingerprint(original);
        if (upgrade) await run(original,'prepare');
        await fs.cp(original,copy,{recursive:true,preserveTimestamps:true});
        const parked = original+'-offline';
        assert.equal(dirname(parked),dirname(original));
        await fs.rename(original,parked);
        if (upgrade) {
            await fs.utimes(archive(copy),1700000001.12,1700000001.12);
            await fs.utimes(looseFile(copy),1700000001.12,1700000001.12);
        }
        await run(copy,'moved');
        if (upgrade) {
            await fs.utimes(archive(copy),1700000000,1700000000);
            await fs.utimes(looseFile(copy),1700000000,1700000000);
            await run(copy,'explicit');
            await run(copy,'restore');
        }
        await run(copy,'restart');
        const saved = JSON.parse(await fs.readFile(config(copy),'utf8'));
        assert.equal(saved.dataDir,'.inpx-web');
        if (legacy) {
            assert.deepEqual(saved.converterPaths,{mutool:[join('bin','mutool')],fbc:join('bin','fbc')});
            assert.equal(saved.kindlingPath,'.'+sep+'kindling');
        }
        const source = legacy ? saved.librarySources[0] : saved;
        assert.equal(source.libDir,relative(app(copy),books(copy)));
        assert.equal(source.inpx,relative(app(copy),inpx(copy)));
        await assert.rejects(fs.stat(original),{code:'ENOENT'});
        assert.deepEqual(await fingerprint(copy),before,'Index and generation must not change after a move');
        console.log('ok identical catalogue, generation, books and lookup',before['catalogue.json'].slice(0,16));
        // Force a metadata cache miss during the real update. Re-reading
        // the loose FB2 on a new drive must not change its UID or progress.
        if (legacy) {
            const cache = join(data(copy),'folder-index','two.json');
            await fs.rename(cache,cache+'.bak');
        }
        await library(copy,2);
        await run(copy,'changed');
        assert.notEqual((await fingerprint(copy))['catalogue.json'],before['catalogue.json']);
    }
}
module.exports = {verifyPortable};
