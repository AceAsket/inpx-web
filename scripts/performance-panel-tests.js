const assert=require('assert/strict');
const fs=require('fs');
const path=require('path');
const model=require('../client/components/Search/SettingsDialog/performancePreferences');
const {summarizeReport}=require('../shared/ResourceBenchmarkSummary');

function storage() {const values=new Map();return {getItem:key=>values.get(key)||null,setItem:(key,value)=>values.set(key,value),values};}
function config(id='admin') {return {profileAuthorized:true,currentUserId:id,currentUserProfile:{id,isAdmin:true},rootPathStatic:'/library'};}
function snapshot(extra={}) {
    const limits={total:4,images:4,reviews:4,conversions:4,background:4};
    return {settings:{selected:'balanced',hardMax:8,limits,launchEnv:{},benchmarkEnabled:true,benchmarkTimeoutMs:60000,
        profiles:[{id:'economy',name:'Бережный',limits:{total:2,images:2,reviews:2,conversions:2,background:2}},{id:'balanced',name:'Сбалансированный',limits},
            {id:'performance',name:'Производительный',limits:{total:12,images:6,reviews:12,conversions:6,background:6}}]},sources:[{id:'one',name:'One'},{id:'two',name:'Two'}],
        recommendation:{profile:'economy',measured:false,reason:'Fixture'},machine:{memoryScope:'process',cpuUsageUs:null},processCpu:{user:1,system:1},runtime:{},...extra};
}
function component({memory=storage(),id='admin',read=async()=>snapshot(),start=async()=>{},cancel=async()=>{}}={}) {
    const timers=new Map();let sequence=0;
    const file=path.resolve(__dirname,'../client/components/Search/SettingsDialog/PerformancePanel.vue');
    const script=require('@vue/compiler-sfc').parse(fs.readFileSync(file,'utf8')).descriptor.script.content
        .replace(/^import .*;\r?\n/gm,'').replace('export default','return');
    const options=new Function('preferencesModel','summarizeReport','copyToClipboard','setTimeout','clearTimeout',script)(model,summarizeReport,()=>{},
        callback=>{timers.set(++sequence,callback);return sequence;},timer=>timers.delete(timer));
    const view={...options.data(),...options.methods,$store:{state:{config:config(id),settings:{currentUserId:id}}},
        $root:{api:{getAdminPerformance:read,startAdminBenchmark:start,cancelAdminBenchmark:cancel}}};
    view.preferences=new model.PerformancePreferences(()=>memory);
    for(const [key,get] of Object.entries(options.computed))Object.defineProperty(view,key,{get:()=>get.call(view)});
    return {view,options,timers,memory};
}

function testSmallBenchmarkValuesRemainDistinctFromZeroAndMissingData() {
    const {view}=component();
    assert.equal(view.duration(0.081),'81 мкс');
    assert.equal(view.duration(0.001),'1 мкс');
    assert.equal(view.duration(2119.12),'2,12 с');
    assert.equal(view.duration(0),'< 1 мкс');
    assert.equal(view.duration(-1),'—');
    assert.equal(view.duration(36.76),'36,8 мс');
    assert.equal(view.bytes(2048),'< 0,1 МиБ');
    assert.equal(view.bytes(0),'0 МиБ');
    assert.equal(view.cores(0.1),'< 0,01');
    assert.equal(view.cores(3),'0,03');
    assert.equal(view.cores(0),'0');
    for (const field of ['duration','bytes','cores']) assert.equal(view[field](null),'—');
}

async function testOnlyFileLimitsCanBeResetFromThePerformancePanel() {
    const info=snapshot(), patches=[], updates=[];
    Object.assign(info.settings,{native:true,overrides:{images:1,background:2,conversions:3},
        launchEnv:{INPX_RESOURCE_BACKGROUND:'2',INPX_CONVERSION_CONCURRENCY:'3'}});
    const {view}=component({read:async()=>info});
    view.restorePreferences();await view.refresh();
    const [images,conversions,background]=view.fixedLimits;
    assert.equal(view.limitSource(background),'INPX_RESOURCE_BACKGROUND');
    assert.equal(view.limitSource(conversions),'INPX_CONVERSION_CONCURRENCY');
    await view.clearLimit(background);
    await view.clearLimit(conversions);
    view.$root.stdDialog={confirm:async()=>false};
    await view.clearLimit(images);
    assert.equal(view.error,'');
    view.$root.stdDialog.confirm=async()=>true;
    const runtime={settings:{resourceImages:null}};
    view.$root.api.saveAdminRuntime=async patch=>{
        patches.push(patch);
        info.settings.overrides.images=null;
        return {runtime};
    };
    view.$emit=(...args)=>updates.push(args);
    await view.clearLimit(images);
    assert.deepEqual(patches,[{resourceImages:null}]);
    assert.deepEqual(updates,[['runtime-updated',runtime]]);
    assert.deepEqual(view.fixedLimits.map(field=>field.key),['conversions','background']);
}

async function testServerProfileDraftIsIndependentAndRejectsInvalidLimits() {
    const info=snapshot(), calls=[];
    info.settings.overrides={images:3};
    info.settings.customLimits={total:8,reviews:6,images:4,conversions:3,background:2};
    const {view}=component({read:async()=>info,start:async options=>calls.push(options)});
    view.$refs={};
    view.restorePreferences();await view.refresh();
    await view.setServerProfile('custom');
    assert.equal(view.profileLimits.images,3);
    const original=view.customLimits;
    view.profileDraft.background=1.5;
    await view.saveProfile();await view.testProfile();
    assert(view.profileError);assert.equal(calls.length,0);
    view.profileDraft.background=1;
    await view.testProfile();
    const expected={total:8,reviews:6,images:3,conversions:3,background:1};
    assert.deepEqual(calls,[{mode:'custom',sourceId:'one',limits:expected}]);
    assert.equal(view.customLimits,original);
    assert.equal(view.info.settings.selected,'balanced');
    assert.equal(view.info.settings.customLimits.background,2);
    view.$root.api.setAdminResourceProfile=async()=>{throw new Error('Failed to save');};
    await view.saveProfile();
    assert.equal(view.error,'Failed to save');
    assert.deepEqual(view.profileLimits,expected);
    view.$root.api.setAdminResourceProfile=async(profile,limits)=>calls.push({profile,limits});
    await view.saveProfile();
    assert.deepEqual(calls[1],{profile:'custom',limits:{...expected,images:4}},'A forced image limit must not replace the saved custom limit');
    assert.equal(view.profileDraft,null);
    info.settings.overrides={total:4,images:2};
    view.editProfile();
    assert.equal(view.profileLimits.total,4);
    assert.equal(view.profileLimits.reviews,4);
    view.profileDraft.background=1;
    await view.saveProfile();
    assert.deepEqual(calls[2],{profile:'custom',limits:{...info.settings.customLimits,background:1}});
    assert.equal(view.profileDraft,null);
    view.editProfile();view.restorePreferences();
    assert.equal(view.profileDraft,null);
}

async function testNativeComparisonAndRecommendationGuards() {
    const info=snapshot();
    info.settings.native=true;
    info.settings.hardMax=3;
    const {view}=component({read:async()=>info});
    view.restorePreferences();await view.refresh();
    assert.equal(view.selected,'compare');
    assert.equal(view.testLimit,3);
    assert.equal(view.sharedTest,false);
    assert.equal(view.idleLabel('balanced'),'20–21 мин');
    assert.equal(view.idleLabel('economy'),'1–2 мин');
    info.indexMemory={selected:false};
    assert.equal(view.idleLabel('economy'),'Кэш сохраняется');
    info.indexMemory={selected:true};
    assert.equal(view.idleLabel('balanced'),'1–2 мин');
    info.settings.hardMax=1;
    assert.equal(view.sharedTest,true);
    info.settings.hardMax=3;
    const recommendation=info.recommendation={profile:'economy',measured:true,suggested:true,reason:'Близкое время'};
    info.report={schema:2,mode:'compare',source:{id:'one'},engine:'rust',confidence:'measured',
        criteria:{probeP95Ms:100,timerLagP95Ms:100,memoryRatio:0.85,minProbeSamples:5},
        rows:['economy','balanced','performance'].map(profile=>({profile,completed:true,elapsedMs:91,
            probeP95Ms:0.076,probeSuccessfulSamples:12,probeTimeouts:0,probeFailures:0,timerLagP95Ms:2,
            memoryScope:'cgroup',memoryRatio:0.4,rounds:6,tasksPerPass:24,tasksPerStage:12}))};
    assert.equal(view.advice, recommendation);
    assert.equal(view.resultHeadline,'Рекомендуем «Бережный»');
    info.report.scenarioVersion=1;
    assert.equal(view.resultHeadline,'Рекомендуем «Бережный»');
    assert.equal(view.allProfilesPassed,true);
    info.report.rows[2].probeTimeouts=1;
    assert.equal(view.resultHeadline,'Рекомендуем «Бережный»');
    info.report.rows[2].probeTimeouts=0;
    delete info.report.scenarioVersion;
    info.recommendation={sameLimits:true,measured:false,reason:'Лимиты совпадают'};
    assert.equal(view.advice,null);
    for (const row of info.report.rows) row.measuredAs='economy';
    assert.equal(view.measuredRows.length,1);
    assert.equal(view.measuredRows[0].label,'Все три режима');
    for (const row of info.report.rows) row.measuredAs=row.profile;
    assert.equal(view.measuredRows.length,3);
    assert.equal(view.resultHeadline,'Можно оставить «Сбалансированный»');
    info.settings.selected='unlimited';
    assert.equal(view.resultHeadline,'Сравнение без рекомендации');
    info.settings.selected='balanced';info.recommendation=recommendation;
    assert.match(view.reportWorkload,/12 проверок файлов и 12 проверок содержимого/);
    info.indexMemory={selected:null};
    for (const row of info.report.rows) row.limits=info.settings.limits;
    info.report.scenarioVersion=1;
    assert.equal(view.readerTest,true);
    assert.equal(view.deliveryTest,false);
    info.report.scenarioVersion=2;
    assert.equal(view.deliveryTest,true);
    assert.equal(view.readerTest,true);
    assert.match(view.reportWorkload,/медианы за 6 проходов/);
    assert.match(view.adviceBenefit,/одновременных загрузок/);
    info.recommendation={...recommendation,profile:'balanced'};
    info.report.criteria.performanceRatio=0.75;
    assert.equal(view.showConcurrencyHint,false);
    const fast=info.report.rows[2];
    fast.limits={...info.settings.limits,images:6,conversions:6};
    assert.equal(view.showConcurrencyHint,true);
    const unlimited={id:'unlimited',name:'Без ограничений',limits:{total:null,reviews:null,images:2,conversions:null,background:null}};
    info.settings.profiles.push(unlimited);
    assert.equal(view.limitRows.length,4);
    assert.equal(view.limitRows[3].limits.images,2);
    assert.equal(view.compactLimit(view.limitRows[3].limits.total),'∞');
    assert.equal(view.measuredRows.length,3);
    info.report.stale=true;
    assert.equal(view.limitRows.length,3);
    info.report.stale=false;
    info.settings.profiles.pop();
    fast.memoryRatio=0.8;
    assert.equal(view.showConcurrencyHint,false);
    fast.memoryRatio=0.4;
    info.recommendation=recommendation;
    assert.equal(view.showConcurrencyHint,false);
    delete info.report.scenarioVersion;
    info.report.stale=true;assert.equal(view.advice,null);
    info.report.stale=false;info.report.legacy=true;assert.equal(view.advice,null);
    info.report.legacy=false;info.job={state:'running'};assert.equal(view.advice,null);
    info.job={state:'failed'};assert.equal(view.advice,null);
    info.job=null;view.sourceId='two';assert.equal(view.advice,null);
    view.sourceId='one';info.report.rows[0].probeTimeouts=1;assert.equal(view.advice,null);
    info.report.rows[0].probeTimeouts=0;info.report.rows[1].otherWork=true;assert.equal(view.advice,null);
    info.report.rows[1].otherWork=false;info.report.confidence='partial';assert.equal(view.advice,null);
    for (const row of info.report.rows) {row.memoryScope='process';row.memoryRatio=null;}
    recommendation.measured=false;assert.equal(view.advice,recommendation);
    assert.match(view.resultHeadline,/Предварительно/);
    recommendation.profile='performance';assert.equal(view.advice,null);
    recommendation.profile='balanced';info.report.mode='profile';assert.equal(view.advice,null);
}

function testUnlimitedConversionLimitSource() {
    const {view} = component();
    const source = (conversions, launchEnv, fileConversionLimit, selected='unlimited') => {
        view.info = {settings:{selected, limits:{conversions}, launchEnv, fileConversionLimit}};
        return view.conversionLimitSource;
    };
    assert.equal(source(null, {}, null), '');
    assert.equal(source(1, {}, 1), 'config.json · conversionConcurrency');
    assert.equal(source(2, {INPX_CONVERSION_CONCURRENCY:'2'}), 'INPX_CONVERSION_CONCURRENCY');
    assert.equal(source(2, {INPX_RESOURCE_CONVERSIONS:'3', INPX_RESOURCE_TOTAL:'2'}), 'INPX_RESOURCE_TOTAL');
    assert.equal(source(3, {INPX_RESOURCE_CONVERSIONS:'3', INPX_CONVERSION_CONCURRENCY:'2'}), 'INPX_RESOURCE_CONVERSIONS');
    assert.equal(source(2, {}, null, 'balanced'), '');
}

async function testPerformancePreferencesAreBoundedWhitelistedAndProfileScoped() {
    const memory=storage(),preferences=new model.PerformancePreferences(()=>memory);
    const a=model.preferenceScope(config('a'),{currentUserId:'a'}),b=model.preferenceScope(config('b'),{currentUserId:'b'});
    const draft={selected:'custom',sourceId:'two',customLimits:{total:6,images:2,reviews:3,conversions:2},
        config:{telegramProxyPassword:'must-not-persist'},profileAccessToken:'must-not-persist'};
    assert(preferences.write(a,draft));assert.equal(preferences.read(b),null);
    assert.equal(preferences.read(a).selected,'custom');assert(!memory.getItem(model.KEY).includes('must-not-persist'));
    assert.equal(model.preferenceScope({...config('a'),profileAuthorized:false},{currentUserId:'a'}),'');
    assert.equal(model.preferenceScope(config('a'),{currentUserId:'b'}),'');
    assert.notEqual(model.preferenceScope({...config('a'),rootPathStatic:'/other'},{}),a);
    const original=preferences.read(a);original.customLimits.total=100;assert.equal(preferences.read(a).customLimits.total,6);
    const dirty=JSON.parse(memory.getItem(model.KEY));dirty.entries[0].draft.secret='must-not-persist';dirty.entries[0].config={secret:'must-not-persist'};
    memory.setItem(model.KEY,JSON.stringify(dirty));preferences.write(b,{...draft,selected:'economy'});
    assert(!memory.getItem(model.KEY).includes('must-not-persist'),'Existing stored entries must be sanitized too');
    for(let i=0;i<30;i++)preferences.write('profile-'+i,draft);
    assert.equal(JSON.parse(memory.getItem(model.KEY)).entries.length,20);assert(memory.getItem(model.KEY).length<32768);
    const denied=new model.PerformancePreferences(()=>({getItem:()=>{throw new Error('blocked');},setItem:()=>{throw new Error('quota');}}));
    assert.equal(denied.read(a),null);assert.equal(denied.write(a,draft),false);assert.equal(denied.available,false);
}

async function testPerformanceDraftReopensAndInvalidLimitsRemainVisible() {
    const memory=storage(),first=component({memory});first.view.restorePreferences();await first.view.refresh();
    assert.equal(first.view.selected,'balanced','Initial test choice follows active server profile, not a recommendation');
    Object.assign(first.view,{selected:'custom',sourceId:'two',customLimits:{total:6,images:1.5,reviews:-1,conversions:''}});
    first.view.savePreferences();assert.equal(first.view.preferenceStatus,'');
    const restored=component({memory,read:async()=>{const value=snapshot();value.settings.hardMax=4;return value;}});
    restored.view.restorePreferences();await restored.view.refresh();
    assert.equal(restored.view.selected,'custom');assert.equal(restored.view.sourceId,'two');
    assert.deepEqual(restored.view.customLimits,{total:6,images:1.5,reviews:-1,conversions:''});assert(restored.view.customError);
    assert.equal(restored.view.info.settings.selected,'balanced','Local draft never applies the server profile');
    const missing=component({memory,read:async()=>snapshot({sources:[{id:'one',name:'One'}]})});
    missing.view.restorePreferences();await missing.view.refresh();assert.equal(missing.view.sourceId,'one');assert.match(missing.view.sourceNotice,/недоступно/);
}

async function testPerformancePresetCustomCompareSendExplicitPlansAndErrorsResumePolling() {
    const requests=[],page=component({start:async options=>{requests.push(options);}}),view=page.view;
    view.restorePreferences();await view.refresh();view.selected='economy';await view.start();
    assert.deepEqual(requests[0],{sourceId:'one',mode:'profile',profileId:'economy'});
    view.selected='compare';await view.start();assert.deepEqual(requests[1],{sourceId:'one',mode:'compare'});assert.deepEqual(view.environment,{});
    view.selected='custom';view.customLimits={total:3,images:2,reviews:3,conversions:1};await view.start();
    assert.deepEqual(requests[2],{sourceId:'one',mode:'custom',limits:{total:3,images:2,reviews:3,conversions:1}});
    assert.equal(view.info.settings.selected,'balanced');assert.equal(view.environment.INPX_RESOURCE_TOTAL,'3');
    view.$root.api.startAdminBenchmark=async()=>{throw new Error('temporary start failure');};await view.start();
    assert.match(view.error,/temporary start failure/);assert.equal(view.busy,false);assert.equal(page.timers.size,1);
    view.$root.api.cancelAdminBenchmark=async()=>{throw new Error('temporary cancel failure');};await view.cancel();
    assert.match(view.error,/temporary cancel failure/);assert.equal(page.timers.size,1);
}

async function testPerformanceProfileChangesIgnoreLateMetricsAndActions() {
    let release;
    const page=component({read:()=>new Promise(resolve=>{release=resolve;})}),view=page.view;
    view.restorePreferences();view.selected='economy';view.sourceId='one';view.customLimits={total:2,images:1,reviews:2,conversions:1};
    const old=view.refresh();
    const bScope=model.preferenceScope(config('b'),{currentUserId:'b'});
    view.preferences.write(bScope,{selected:'performance',sourceId:'two',customLimits:{total:5,images:2,reviews:5,conversions:2}});
    view.$store.state={config:config('b'),settings:{currentUserId:'b'}};view.restorePreferences();
    view.$root.api.getAdminPerformance=async()=>snapshot({marker:'new-profile'});await view.refresh();
    release(snapshot({marker:'old-profile'}));await old;
    assert.equal(view.info.marker,'new-profile');assert.equal(view.selected,'performance');assert.equal(view.sourceId,'two');
    const aScope=model.preferenceScope(config(),{currentUserId:'admin'});assert.equal(view.preferences.read(aScope).selected,'economy');
    let finishAction;view.$root.api.startAdminBenchmark=()=>new Promise(resolve=>{finishAction=resolve;});
    const action=view.start();page.options.beforeUnmount.call(view);finishAction();await action;
    assert.equal(page.timers.size,0,'A late action must not revive polling after closing the panel');
}

module.exports=[testSmallBenchmarkValuesRemainDistinctFromZeroAndMissingData,testServerProfileDraftIsIndependentAndRejectsInvalidLimits,
    testOnlyFileLimitsCanBeResetFromThePerformancePanel,testNativeComparisonAndRecommendationGuards,
    testUnlimitedConversionLimitSource,testPerformancePreferencesAreBoundedWhitelistedAndProfileScoped,testPerformanceDraftReopensAndInvalidLimitsRemainVisible,
    testPerformancePresetCustomCompareSendExplicitPlansAndErrorsResumePolling,testPerformanceProfileChangesIgnoreLateMetricsAndActions];
if(require.main===module)(async()=>{for(const test of module.exports){await test();console.log('ok '+test.name);}})()
    .catch(error=>{console.error(error);process.exitCode=1;});
