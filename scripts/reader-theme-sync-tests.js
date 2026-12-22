const assert = require('node:assert/strict');
const path = require('node:path');
const {setTimeout: sleep} = require('node:timers/promises');
const {loadClient} = require('./catalog-list-filter-tests');
const {createReaderThemeSync} = require('../client/components/Api/readerThemeSync');
const {watchReaderEvents} = require('../client/components/Api/readerEvents');

async function testReaderThemePartialChanges() {
    const Reader = loadClient(path.resolve(__dirname, '../client/components/Reader/Reader.vue')).default;
    const reader = new Reader(), requests = [];
    const profile = {id:'alice', readerPreferences:{followAppTheme:true, theme:'sepia', readerPreferencesVersion:2,
        regularProfile:{pagePaddingLeft:26, pagePaddingRight:30}, einkProfile:{fontSize:19, einkInkTone:12}}};
    reader.$route = {query:{}, params:{}};
    reader.$store = {state:{settings:{currentUserId:'alice'},config:{currentUserProfile:profile,profileAuthorized:true}}};
    reader.$root = {api:{updateReaderPreferences: async patch => {
        requests.push(patch);
        return {preferences:{...profile.readerPreferences, ...patch}};
    }}};
    reader.writeStoredReaderPreferences = async() => {};
    reader.savePreferencesDebounced = () => {};
    reader.applyReaderPreferences(profile.readerPreferences);
    reader.updateActivePreferences({fontSize:21});
    const apply = reader._options.watch.profileFollowAppTheme.bind(reader);
    apply(false);
    assert.equal(reader.preferences.fontSize,21);
    await reader.persistPreferences();
    assert.deepEqual(requests.shift(),{fontSize:21});
    reader.updateActivePreferences({pagePaddingLeft:23});
    await reader.persistPreferences();
    const [device] = requests.splice(0);
    assert.deepEqual(Object.keys(device), ['regularProfile']);
    assert.equal(device.regularProfile.pagePaddingRight,30);
    assert.equal(device.regularProfile.pagePaddingLeft,23);
    reader.setTheme('eink');
    await reader.persistPreferences();
    assert.deepEqual(requests.shift(),{theme:'eink',followAppTheme:false});
    reader.updateActivePreferences({fontSize:23});
    await reader.persistPreferences();
    const [ink] = requests.splice(0);
    assert.deepEqual(Object.keys(ink),['einkProfile']);
    assert.equal(ink.einkProfile.einkInkTone,12);
    reader.setFollowAppTheme(false);
    reader.setFollowAppTheme(true);
    await reader.persistPreferences();
    assert.deepEqual(requests.shift(),{followAppTheme:true});
    reader.$route.query.bookUid = 'open';
    reader.reflowReaderLayout = () => assert.fail('Identical geometry must not reflow');
    reader.preferences = {...reader.preferences,theme:'sepia'};
    apply(false);
    apply(true);
    await reader.persistPreferences();
    assert.deepEqual(requests,[]);
}

async function testReaderThemePendingWritesAndRetry() {
    const values = [], sync = createReaderThemeSync('alice',false,async()=>assert.fail(),v=>values.push(v));
    const old = sync.snapshot();
    sync.stage(true);
    assert.equal(sync.accept(old,false),false);
    assert.equal(sync.accept(sync.snapshot(),false),false);
    const first = Promise.withResolvers(), second = Promise.withResolvers();
    const sent = [];
    const push = (value, gate) => sync.save({followAppTheme:value},async() => {
        sent.push(value);
        await gate.promise;
        return {preferences:{followAppTheme:value}};
    });
    const one = push(true,first);
    await Promise.resolve();
    const two = push(false,second);
    assert.deepEqual(sent,[true]);
    first.resolve();
    await one;
    assert.equal(values.at(-1),false);
    assert.equal(sync.value,false);
    second.resolve();
    await two;
    assert.deepEqual(sent,[true,false]);
    await assert.rejects(sync.save({followAppTheme:true},async()=>{throw new Error('offline');}),/offline/);
    assert.equal(sync.value,false);
    await sync.save({followAppTheme:true},async()=>({preferences:{followAppTheme:true}}));
    assert.equal(sync.value,true);
    const stale = sync.snapshot();
    assert(sync.accept(sync.snapshot(),true));
    assert(!sync.accept(stale,false));
    assert(!sync.accept(sync.snapshot(),'false'));
    const delayed = Promise.withResolvers();
    const write = sync.save({followAppTheme:false},()=>delayed.promise);
    await Promise.resolve();
    sync.dispose();
    const count = values.length;
    delayed.resolve({preferences:{followAppTheme:true}});
    await write;
    assert.equal(values.length,count);
    assert(sync.signal.aborted);
}

async function testReaderThemeEventsAndProfileIsolation() {
    let observer, reads = 0, removed = false;
    const connection = {isOpen:true,ws:{},observe(callbacks){observer=callbacks;return ()=>{removed=true;};}};
    let response = {profileAuthorized:true,currentUserProfile:{id:'alice',readerPreferences:{followAppTheme:true}}};
    const values = [];
    const sync = createReaderThemeSync('alice',false,async()=>{
        reads++;
        if (response instanceof Error) throw response;
        return response;
    },value=>values.push(value));
    const listen = watchReaderEvents(connection, async()=>({enabled:true}), event=>{
        if (!event.bookUid) sync.refresh();
    },()=>assert.fail());
    const event = bookUid=>observer.event({type:'client-event',kind:'reader',bookUid},connection.ws);
    // The initial subscription and the refresh are separate timers. On busy
    // runners the event loop may not start the second one within 55 ms.
    for (let i=0; i<100 && !values.length; i++) await sleep(20);
    assert.deepEqual(values,[true]);
    event('book');
    await sleep(125);
    assert.equal(reads,1);
    response = new Error('offline');
    for(let i=0;i<30;i++) event('');
    await sleep(125);
    assert.equal(reads,2);
    assert.equal(sync.value,true);
    response = {profileAuthorized:true,currentUserProfile:{id:'bob',readerPreferences:{followAppTheme:false}}};
    event('');
    await sleep(125);
    assert.deepEqual(values,[true]);
    response = {profileAuthorized:true,currentUserProfile:{id:'alice',readerPreferences:{}}};
    observer.close();
    connection.ws={};
    observer.open(connection.ws);
    for (let i=0; i<100 && values.length<2; i++) await sleep(20);
    assert.deepEqual(values,[true,false]);
    const old = Promise.withResolvers();
    response = old.promise;
    event('');
    await sleep(125);
    listen();
    sync.dispose();
    old.resolve({profileAuthorized:true,currentUserProfile:{id:'alice',readerPreferences:{followAppTheme:true}}});
    await sleep(0);
    assert(removed);
    assert.deepEqual(values,[true,false]);
}

module.exports = [testReaderThemePartialChanges, testReaderThemePendingWritesAndRetry, testReaderThemeEventsAndProfileIsolation];
