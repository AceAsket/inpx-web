const assert = require('node:assert/strict');
const path = require('node:path');
const {createStore} = require('vuex');
const {loadClient} = require('./catalog-list-filter-tests');
const {createUiSync} = require('../client/components/Api/uiSync');
const {normalize} = require('../shared/UiPreferences');

function fixture(send, legacy, items = new Map()) {
    const root = loadClient(path.resolve(__dirname,'../client/store/root.js')).default;
    const store = createStore({...root,state:structuredClone(root.state),strict:true});
    store.initialSettings = {...store.state.settings};
    if (legacy) items.set('vuex',JSON.stringify({settings:legacy}));
    const storage = {getItem:key=>items.get(key) || null,setItem:(key,value)=>items.set(key,value)};
    const {persistSettings} = loadClient(path.resolve(__dirname,'../client/store/persistence.js'));
    persistSettings(store,storage);
    const sync = createUiSync(store,send,storage);
    function config(id,uiPreferences) {
        return {profileAuthorized:!!id,clientApi:{features:['uiPreferences']},currentUserId:id,
            currentUserProfile:{id,uiPreferences}};
    }
    function login(id,ui,uiDefaults) {
        const data = {...config(id,ui),uiDefaults};
        store.commit('setConfig',data);
        store.commit('setSettings',{currentUserId:id});
        sync.connect(data,sync.snapshot());
    }
    return {sync,login,config,store,items,edit:patch=>store.commit('setSettings',patch)};
}

async function testUiPreferencesWhitelistAndMigration() {
    const ui = {uiTheme:'sepia',uiAccent:'#12adFE',uiDensity:'large',langDefault:'ru,en',limit:42,
        discoveryExternalLimit:24,showDates:true};
    assert.deepEqual(normalize({...ui,currentUserId:'bob',profileAccessToken:'secret',
        bookCardView:'other',abCacheEnabled:true,showCounts:1,discoveryExternalUrl:'private'}),ui);
    assert.deepEqual(normalize({limit:1001,langDefault:'x\n',uiAccent:'url()',discoveryExternalLimit:0}),{});
    const writes = [];
    const f = fixture(async(id,patch,initialize)=>{
        writes.push({id,patch,initialize});
        return {uiPreferences:patch};
    },{...ui,currentUserId:'alice',darkTheme:true,accessToken:'secret'});
    f.login('',{});
    f.login('bob',{});
    assert.equal(f.store.state.settings.uiTheme,'emerald');
    f.login('alice',{});
    await f.sync.flush();
    assert.deepEqual(writes,[{id:'alice',patch:{...ui,themeMode:'dark'},initialize:true}]);
    assert.equal(f.store.state.settings.darkTheme,true);
    f.edit({lastSection:'/profile',readerFollowAppTheme:true,abCacheEnabled:false});
    await f.sync.flush();
    assert.equal(writes.length,1);
    f.login('bob',{uiTheme:'indigo'});
    assert.equal(f.store.state.settings.limit,20);
    assert.equal(f.store.state.settings.uiTheme,'indigo');
    f.login('alice',{uiTheme:'graphite'});
    assert.equal(f.store.state.settings.uiTheme,'graphite');
    f.sync.dispose();
}

async function testUiPreferencesFirstVisitUsesServerDefaults() {
    const defaults = {langDefault:'ru',limit:40,darkTheme:true};
    for (const defaultsSet of [false,true]) {
        const writes = [];
        const f = fixture(async(id,patch)=>{
            writes.push(patch);
            return {uiPreferences:patch};
        },{defaultsSet,langDefault:'en',limit:20,darkTheme:false,bookClickAction:'reader'});
        const expected = defaultsSet ? {langDefault:'en',limit:20,themeMode:'light'} :
            {langDefault:'ru',limit:40,themeMode:'dark'};
        for (const id of ['', 'alice']) {
            f.login(id,{},defaults);
            await f.sync.flush();
            assert.equal(f.store.state.settings.langDefault,expected.langDefault);
            assert.equal(f.store.state.settings.limit,expected.limit);
            assert.equal(f.store.state.settings.darkTheme,expected.themeMode === 'dark');
            assert.equal(f.store.state.settings.bookClickAction,'reader');
        }
        assert.deepEqual(writes,[{...(defaultsSet ? expected : {}),bookClickAction:'reader'}]);
        f.sync.dispose();
    }
}

async function testUiPreferencesDeviceIsolationAndRetries() {
    const writes = [];
    const f = fixture(async(id,patch)=>{
        writes.push([id,patch]);
        throw new Error('offline');
    });
    f.login('alice',{uiTheme:'indigo'});
    f.sync.setLocal(true);
    f.edit({limit:100,uiTheme:'eink'});
    f.sync.receive(f.config('alice',{uiTheme:'oled'}),f.sync.snapshot());
    assert.equal(f.store.state.settings.uiTheme,'eink');
    f.login('bob',{});
    assert.equal(f.store.state.uiSync.local,false);
    assert.equal(f.store.state.settings.uiTheme,'emerald');
    f.login('alice',{uiTheme:'oled'});
    assert.equal(f.store.state.uiSync.local,true);
    assert.equal(f.store.state.settings.limit,100);
    f.sync.setLocal(false);
    assert.equal(f.store.state.settings.limit,20);
    assert.equal(f.store.state.settings.uiTheme,'oled');
    assert.equal(writes.length,0);
    const old = f.sync.snapshot();
    f.edit({uiDensity:'compact'});
    f.sync.receive(f.config('alice',{uiDensity:'normal'}),old);
    await f.sync.flush();
    assert.equal(f.store.state.uiSync.error,true);
    assert.deepEqual(writes,[['alice',{uiDensity:'compact'}]]);
    f.sync.dispose();
    const g = fixture(async(id,patch)=>{
        writes.push([id,patch]);
        return {uiPreferences:{...patch,uiTheme:'oled'}};
    },null,f.items);
    g.login('alice',{uiTheme:'oled'});
    await g.sync.flush();
    assert.equal(g.store.state.settings.uiDensity,'compact');
    assert.equal(g.store.state.uiSync.error,false);
    assert.deepEqual(writes[1],writes[0]);
    g.sync.dispose();
}

async function testUiPreferencesRejoinDiscardsOfflineEdits() {
    let remote = {uiTheme:'indigo'}, offline = true;
    const writes = [];
    const f = fixture(async(id,patch)=>{
        writes.push(patch);
        if (offline) throw new Error('offline');
        remote = {...remote,...patch};
        return {uiPreferences:remote};
    });
    f.login('alice',remote);
    f.edit({uiTheme:'sepia'});
    await f.sync.flush();
    assert.equal(f.store.state.uiSync.error,true);
    f.sync.setLocal(true);
    assert.equal(f.store.state.settings.uiTheme,'sepia');
    offline = false;
    remote = {uiTheme:'oled'};
    f.sync.receive(f.config('alice',remote),f.sync.snapshot());
    f.sync.setLocal(false);
    await f.sync.flush();
    assert.equal(remote.uiTheme,'oled');
    assert.equal(f.store.state.settings.uiTheme,'oled');
    assert.deepEqual(writes,[{uiTheme:'sepia'}]);
    f.sync.setLocal(true);
    assert.equal(f.store.state.settings.uiTheme,'sepia');
    f.sync.dispose();
}

async function testUiPreferencesRejoinIgnoresDelayedWriter() {
    let finish, signal;
    const writes = [];
    const f = fixture((id,patch,initialize,abort)=>{
        writes.push(patch);
        if (writes.length > 1) return Promise.resolve({uiPreferences:{uiTheme:'oled',...patch}});
        signal = abort;
        return new Promise(resolve=>{finish=resolve;});
    });
    f.login('alice',{uiTheme:'indigo'});
    f.edit({uiTheme:'graphite'});
    const sending = f.sync.flush();
    f.edit({limit:50});
    f.sync.setLocal(true);
    f.sync.receive(f.config('alice',{uiTheme:'oled',limit:30}),f.sync.snapshot());
    f.sync.setLocal(false);
    finish({uiPreferences:{uiTheme:'graphite'}});
    await sending;
    assert.equal(signal.aborted,true);
    assert.equal(f.store.state.settings.uiTheme,'oled');
    assert.equal(f.store.state.settings.limit,30);
    assert.deepEqual(writes,[{uiTheme:'graphite'}]);
    f.edit({limit:40});
    await f.sync.flush();
    assert.deepEqual(writes[1],{limit:40});
    f.sync.dispose();
}

async function testUiPreferencesRejoinClearsOldDeviceQueue() {
    const key = 'inpx-web-ui-v1:user:alice';
    const items = new Map([[key,JSON.stringify({local:true,device:{uiTheme:'sepia'},
        seed:{uiTheme:'indigo'},pending:{limit:50}})]]);
    const writes = [];
    const f = fixture(async(id,patch)=>{
        writes.push(patch);
        return {uiPreferences:patch};
    },null,items);
    f.login('alice',{});
    assert.equal(f.store.state.settings.uiTheme,'sepia');
    f.sync.setLocal(false);
    await f.sync.flush();
    assert.deepEqual(writes,[]);
    assert.deepEqual(JSON.parse(items.get(key)),{local:false,device:{uiTheme:'sepia'},seed:{},pending:{}});
    assert.equal(f.store.state.settings.uiTheme,'emerald');
    assert.equal(f.store.state.settings.limit,20);
    f.sync.dispose();
}

async function testUiPreferencesDelayedReplyCannotChangeNewProfile() {
    let finish;
    const f = fixture(()=>new Promise(resolve=>{finish=resolve;}));
    f.login('alice',{});
    f.edit({uiTheme:'indigo'});
    const pending = f.sync.flush();
    f.login('bob',{uiTheme:'oled'});
    finish({uiPreferences:{uiTheme:'indigo'}});
    await pending;
    assert.equal(f.store.state.settings.uiTheme,'oled');
    f.sync.dispose();
}

module.exports = [testUiPreferencesWhitelistAndMigration,testUiPreferencesFirstVisitUsesServerDefaults,
    testUiPreferencesDeviceIsolationAndRetries,
    testUiPreferencesRejoinDiscardsOfflineEdits,testUiPreferencesRejoinIgnoresDelayedWriter,
    testUiPreferencesRejoinClearsOldDeviceQueue,
    testUiPreferencesDelayedReplyCannotChangeNewProfile];
