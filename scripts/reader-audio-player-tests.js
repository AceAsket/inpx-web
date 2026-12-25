const assert = require('assert/strict');
const fs = require('fs');
const path = require('path');
const {parse} = require('@vue/compiler-sfc');

module.exports = async function testReaderAudioPlayer() {
    const storage = new Map();
    const localStorage = {getItem: key => storage.get(key), setItem: (key, value) => storage.set(key, value)};
    const script = parse(fs.readFileSync(path.join(__dirname, '../client/components/Reader/ReaderAudio.vue'), 'utf8')).descriptor.script.content;
    const component = new Function('navigator', 'localStorage', 'MediaMetadata', 'require', script.replace('export default', 'return'))(
        {}, localStorage, undefined, require('module').createRequire(path.resolve(__dirname, '../client/components/Reader/ReaderAudio.vue')));
    const parts = [{index: 0, title: 'Первая', characters: 100}, {index: 1, title: 'Вторая', characters: 100}, {index: 2, title: 'Третья', characters: 100}];
    function player(api = {}) {
        const audio = {currentTime: 0, duration: 60, paused: true, playbackRate: 1,
            pause() { this.paused = true; }, load() {}, removeAttribute() {}, hasAttribute() {return false;},
            play() { this.paused = false; return Promise.resolve(); }};
        const instance = {...component.data(), bookUid: 'book-a',
            $store: {state: {settings: {currentUserId: 'profile-a'}, config: {rootPathStatic: '/books'}}},
            $refs: {audio, preloadAudio: {...audio}},
            $root: {api: {getReaderAudioPlan: async() => ({chapters: parts, estimate: null}),
                audioPosition: async() => ({progress: {revision: 0}}),
                cancelReaderAudio: async() => {},
                prepareReaderAudio: async() => ({id: 'chapter', state: 'ready', url: '/chapter.mp3'}),
                previewReaderVoice: async() => ({id: 'preview', state: 'ready', url: '/preview.mp3'}), ...api}},
        };
        for (const [name, method] of Object.entries(component.methods)) instance[name] = method.bind(instance);
        return instance;
    }
    const files = player();
    files.recording = {url:'/first.mp3'};
    await files.open();
    files.rate = 1.5;
    files.close();
    files.bookUid = 'book-b';
    files.recording = {url:'/second.mp3'};
    await files.open();
    assert.equal(files.rate, 1, 'A manually selected recording has its own default speed');
    files.close();
    files.bookUid = 'book-a';
    files.recording = {url:'/first.mp3'};
    await files.open();
    assert.equal(files.rate, 1.5, 'Manual selection restores the saved speed');
    files.close();
    await files.open(true, 1.25);
    assert.equal(files.rate, 1.25, 'Automatic continuation overrides a saved speed');
    files.close();

    const resume = player();
    const key = resume.positionKey();
    storage.set(key, JSON.stringify({chapter: 1, time: 12, rate: 0.75}));
    await resume.loadPlan();
    assert.equal(resume.chapterIndex, 1);
    assert.equal(resume.rate, 0.75);
    await resume.prepare();
    resume.rate = 2; // A user changes speed while metadata is still loading.
    resume.restorePosition();
    assert.equal(resume.$refs.audio.currentTime, 12);
    assert.equal(resume.$refs.audio.playbackRate, 2, 'Loading metadata must not undo a new player speed');
    resume.$refs.audio.currentTime = 13;
    await resume.prepare(true);
    resume.$refs.audio.currentTime = 4;
    resume.rate = 1.5;
    resume.applyRate();
    assert.deepEqual(JSON.parse(storage.get(key)), {chapter: 1, time: 13, rate: 2}, 'A voice preview must not overwrite the book position or rate');
    resume.close();

    const requested = [];
    const continuation = player({prepareReaderAudio: async(book, speaker, mode, chapter) => {
        requested.push(chapter); return {state: 'ready', url: '/third.mp3'};
    }});
    continuation.chapters = parts; continuation.storageKey = continuation.positionKey();
    continuation.src = '/first.mp3'; continuation.nextSrc = '/second.mp3';
    continuation.$refs.audio.currentTime = 60; continuation.rate = 1.25;
    continuation.onEnded();
    continuation.restorePosition();
    assert.equal(continuation.src, '/second.mp3');
    assert.equal(continuation.activeChapter, 1);
    assert.equal(continuation.$refs.audio.currentTime, 0, 'The next chapter must not inherit the previous chapter position');
    assert.equal(continuation.$refs.audio.paused, false);
    assert.equal(continuation.$refs.audio.playbackRate, 1.25);
    assert.deepEqual(requested, [], 'Prefetch waits until playback starts');
    continuation.onPlay();
    assert.deepEqual(requested, [2], 'Playback uses the prefetched second chapter and prepares only the third');
    continuation.close();
    for (const mode of ['online', 'chapters']) {
        const following = player();
        Object.assign(following, {mode, visible:true, followSpeech:true, followReady:false,
            src:'/first.mp3', nextSrc:'/second.mp3', chapters:[
                {anchor:{textSnippet:'Начало первой страницы'}}, {anchor:{textSnippet:'Начало второй страницы'}},
            ]});
        const audio = following.$refs.audio;
        Object.assign(audio, {paused:false, src:'/first.mp3', currentSrc:'/first.mp3',
            readyState:2, HAVE_CURRENT_DATA:2, getAttribute:() => audio.src});
        const spoken = [];
        following.$emit = (event, anchor) => {assert.equal(event, 'follow-anchor'); spoken.push(anchor.textSnippet);};
        following.followCurrentClip();
        assert.deepEqual(spoken, [], 'Wait for page layout');
        following.followReady = true;
        component.watch.followReady.call(following, true);
        following.onTimeUpdate();
        assert.deepEqual(spoken, ['Начало первой страницы'], 'Follow once when layout finishes during playback');
        following.onEnded();
        following.onTimeUpdate();
        assert.equal(spoken.length, 1, 'Ignore old media events during the prefetched clip handoff');
        audio.src = audio.currentSrc = '/second.mp3';
        audio.paused = true;
        following.onTimeUpdate();
        assert.equal(spoken.length, 1, 'Paused audio does not turn the page');
        audio.paused = false;
        following.onTimeUpdate();
        assert.deepEqual(spoken, ['Начало первой страницы', 'Начало второй страницы']);
        following.close();
    }
    const nextConsumers = [], nextCancels = [];
    const waiting = player({prepareReaderAudio: async(_book, _voice, _mode, chapter, _options, id) => {
        nextConsumers.push([chapter, id]); return {state:'ready', url:'/part.mp3'};
    }, cancelReaderAudio:async id => {nextCancels.push(id);}});
    await waiting.loadPlan(); waiting.chapterIndex = 0; await waiting.prepare();
    waiting.onEnded();
    assert.deepEqual(nextConsumers, [[0, waiting.consumerId], [1, waiting.consumerId]]);
    assert.deepEqual(nextCancels, [], 'Starting the next part reuses the consumer of an unfinished prefetch');
    await Promise.resolve(); waiting.close();

    let finish, delayedId, cancelledId;
    const delayed = player({prepareReaderAudio: (_book, _voice, _mode, _chapter, _options, id) => new Promise(resolve => { finish = resolve; delayedId = id; }),
        cancelReaderAudio:async id => {cancelledId = id;}});
    const preparing = delayed.prepare();
    delayed.close();
    finish({state: 'ready', url: '/late.mp3'});
    await preparing;
    assert.equal(delayed.src, '', 'An old response must not resurrect a closed player');
    assert.match(delayedId, /^[a-f0-9]{32}$/);
    assert.equal(cancelledId, delayedId, 'Closing while preparing cancels the request before it returns a job ID');
    delayed.bookUid = 'book-b';
    assert.notEqual(delayed.positionKey(), key);
    delayed.bookUid = 'book-a'; delayed.$store.state.settings.currentUserId = 'profile-b';
    assert.notEqual(delayed.positionKey(), key);
    const tuningCalls = [];
    const tuning = player({previewReaderVoice: async(...args) => { tuningCalls.push(args); return {state: 'ready', url: '/custom-preview.mp3'}; },
        prepareReaderAudio: async(...args) => { tuningCalls.push(args); return {state: 'ready', url: '/custom.mp3'}; }});
    const plainKey = tuning.positionKey();
    tuning.draftOptions = {...tuning.draftOptions, pitch: 'low', chapterPauseMs: 2000, dictionary: 'Гермиона = Герми+она'};
    tuning.applyTuning();
    assert.notEqual(tuning.positionKey(), plainKey, 'Changed speech timing must not reuse a previous audio position');
    tuning.sampleText = 'Гермиона открыла книгу.';
    await tuning.prepare(true);
    assert.deepEqual(tuningCalls[0].slice(0, 3), ['xenia', tuning.speechOptions, tuning.sampleText]);
    assert.match(tuningCalls[0][3], /^[a-f0-9]{32}$/);
    await tuning.prepare();
    assert.deepEqual(tuningCalls[1].slice(0, 4), ['book-a', 'xenia', 'online', 0]);
    assert.deepEqual(tuningCalls[1][4], tuning.speechOptions);
    const other = player(); other.loadTuning();
    assert.deepEqual(other.speechOptions, tuning.speechOptions, 'Book speech preferences survive reopening');
    tuning.close(); other.close();
    tuning.resetTuning(); assert.equal(tuning.positionKey(), plainKey, 'Returning to defaults restores legacy positions');
    const stress = player({getReaderAudioPlan: async() => ({chapters: parts, engineId: 'stress-v1'})});
    const builtinKey = stress.positionKey();
    storage.set(builtinKey, JSON.stringify({chapter: 1, time: 40}));
    await stress.loadPlan();
    assert.notEqual(stress.positionKey(), builtinKey, 'A different accentuator must not inherit time in old audio');
    assert.equal(stress.chapterIndex, 0);
    stress.chapters = parts;
    stress.acceptNext({state: 'ready', engineId: 'stress-v2', url: '/wrong-engine.mp3'}, stress.generation);
    assert.equal(stress.nextSrc, '', 'A prefetched chapter with another accentuator must not play silently');
    assert.match(stress.nextError, /ударений изменился/);
    stress.src = '/old-engine.mp3'; stress.onEnded();
    assert.equal(stress.src, '');
    assert.equal(stress.state, 'error', 'A changed accentuator stops automatic continuation and requires fresh preparation');
    stress.close();
    let shared = {revision: 0};
    const api = {audioPosition: async(book, variant, position) => {
        if (!position) return {progress: {...shared}};
        if (position.baseRevision !== shared.revision) return {progress: {...shared, conflict: true}};
        shared = {...position, revision: shared.revision + 1};
        return {progress: {...shared}};
    }};
    const phone = player(api), desktop = player(api);
    await phone.loadPlan(); await desktop.loadPlan();
    await phone.prepare(); phone.$refs.audio.currentTime = 22; phone.savePosition(true); await phone.positionWrite;
    assert.equal(shared.time, 22);
    await desktop.prepare(); desktop.$refs.audio.currentTime = 5; desktop.savePosition(true); await desktop.positionWrite;
    assert.equal(desktop.positionConflict, true);
    assert.equal(desktop.$refs.audio.paused, true);
    assert.equal(shared.time, 22, 'An outdated device must not overwrite the listening position');
    const secondPhone = player(api); await secondPhone.loadPlan(); await secondPhone.prepare(); secondPhone.restorePosition();
    assert.equal(secondPhone.$refs.audio.currentTime, 22, 'Another browser restores the server position');
    phone.close(); desktop.close(); secondPhone.close();
    await Promise.all([phone.positionWrite, desktop.positionWrite, secondPhone.positionWrite]);
    let engine = 'one'; const variants = [];
    const switched = player({getReaderAudioPlan: async() => ({chapters: parts, engineId: engine}),
        audioPosition: async(book, variant, position) => { if (position) variants.push(JSON.parse(variant)[0]); return {progress: {revision: 0}}; }});
    await switched.loadPlan();
    engine = 'two';
    switched.acceptStatus({state: 'ready', engineId: engine, url: '/new-engine.mp3'}, switched.generation);
    assert.equal(switched.positionVariant, '', 'A new engine must stop writes under the old audio variant');
    await switched.loadPlan();
    switched.$refs.audio.currentTime = 20; switched.savePosition(true); await switched.positionWrite;
    assert.deepEqual(variants, ['two']);
    switched.close(); await switched.positionWrite;
    const sleep = require('../shared/AudioSleepTimer');
    assert.equal(sleep.expired(sleep.arm('15',1000),901000),true);
    assert.equal(sleep.expired(sleep.arm('15',1000),900999),false);
    assert.equal(sleep.chapterEnded(sleep.arm('chapter'),{chapterEnd:false}),false);
    assert.equal(sleep.chapterEnded(sleep.arm('chapter'),{chapterEnd:true}),true);
    const timed = player(); await timed.loadPlan(); await timed.prepare();
    timed.sleepChoice = '15'; timed.setSleep(); timed.$refs.audio.paused = false;
    timed.sleepTimer.deadline = Date.now() - 1; timed.autoPlay = true;
    assert.equal(timed.checkSleep(),true); assert.equal(timed.$refs.audio.paused,true);
    assert.equal(timed.autoPlay,false); assert.equal(timed.sleepChoice,'off');
    assert.equal(timed.src,'/chapter.mp3','Sleep preserves the loaded recording and listening position');
    timed.close(); await timed.positionWrite;
    const timerPreparations = [];
    const chapterTimer = player({prepareReaderAudio: async(_book, _voice, _mode, chapter) => {
        timerPreparations.push(chapter); return {state:'ready', url:'/part-1.mp3'};
    }});
    await chapterTimer.loadPlan(); chapterTimer.chapterIndex = 0; await chapterTimer.prepare();
    chapterTimer.chapters = parts.map((part,i) => ({...part,chapterEnd:i !== 0}));
    chapterTimer.sleepChoice = 'chapter'; chapterTimer.setSleep();
    chapterTimer.nextSrc = '/part-2.mp3'; chapterTimer.onEnded();
    assert.equal(chapterTimer.activeChapter,1); assert.equal(chapterTimer.autoPlay,true);
    assert.equal(chapterTimer.sleepChoice,'chapter','Do not stop at an internal fragment boundary');
    chapterTimer.onEnded();
    assert.equal(chapterTimer.autoPlay,false,'The next chapter may be ready but must not play after the timer');
    assert.deepEqual(timerPreparations,[0], 'The timer does not prepare an uncached next chapter');
    assert.equal(chapterTimer.chapterIndex, 2, 'The next chapter is selected for manual resumption');
    assert.equal(chapterTimer.sleepChoice,'off'); chapterTimer.close(); await chapterTimer.positionWrite;
    let releasePrefetch;
    const aborted = [], consumers = [];
    const paused = player({prepareReaderAudio: async(_book, _voice, _mode, chapter, _options, id) => {
        consumers.push(id);
        return chapter ? new Promise(resolve => {releasePrefetch = resolve;}) : {state:'ready', url:'/chapter.mp3'};
    }, cancelReaderAudio:async id => {aborted.push(id);}});
    await paused.loadPlan(); paused.chapterIndex = 0; await paused.prepare();
    assert.equal(consumers.length, 1, 'Preparing audio does not prefetch while idle');
    await paused.$refs.audio.play(); paused.onPlay();
    assert.equal(consumers[0], consumers[1]);
    paused.$refs.audio.src = paused.$refs.audio.currentSrc = paused.src;
    paused.$refs.audio.pause(); paused.onPause();
    assert.deepEqual(aborted,[consumers[0]]);
    releasePrefetch({state:'ready', url:'/next.mp3'}); await Promise.resolve(); await Promise.resolve();
    assert.equal(paused.nextSrc, '', 'Late prefetch results do not reload paused audio');
    assert.equal(paused.src, '/chapter.mp3');
    await paused.$refs.audio.play(); paused.onPlay();
    assert.notEqual(consumers[2], consumers[0], 'Resuming uses a fresh consumer');
    paused.close(); releasePrefetch({state:'ready', url:'/next.mp3'});
    const events = [], linked = player({getReaderAudioPlan:async(book,mode,anchor) => ({chapters:parts, startChapter:anchor ? 2 : null})});
    linked.$emit = (...args) => events.push(args); linked.$nextTick = async() => {};
    await linked.openAt({textSnippet:'Текст текущей страницы'});
    assert.equal(linked.activeChapter,2,'Listen here starts the fragment selected by the source text anchor');
    linked.chapters[2] = {...linked.chapters[2],anchor:{textSnippet:'Текущий фрагмент'}};
    linked.readHere(); assert.deepEqual(events,[['read-here',{textSnippet:'Текущий фрагмент'}]]);
    assert.equal(linked.$refs.audio.paused,true,'Reading a fragment pauses the audio before returning to the book');
    linked.close(); await linked.positionWrite;
    let identity = 'profile-a', writes = 0;
    const scoped = player({audioPosition:async(book,variant,progress) => {if (progress) writes++; return {progress:{revision:0}};}});
    Object.defineProperty(scoped,'profileIdentity',{get:() => identity});
    await scoped.loadPlan(); await scoped.prepare(); scoped.$refs.audio.currentTime = 25;
    scoped.savePosition(true); await scoped.positionWrite;
    const previousWrites = writes; identity = 'profile-b';
    component.watch.profileIdentity.call(scoped); await scoped.positionWrite;
    assert.equal(writes,previousWrites,'Profile changes must not save the previous user audio position into the new profile');
    assert.deepEqual(scoped.serverPosition,{}); assert.equal(scoped.positionVariant,'');
    await scoped.loadPlan(); await scoped.prepare();
    scoped.savePosition(true); await scoped.positionWrite;
    const previousBookWrites = writes; scoped.bookUid = 'book-b';
    component.watch.bookUid.call(scoped); await scoped.positionWrite;
    assert.equal(writes,previousBookWrites,'Changing books must not write the old recording position into the new book');
    scoped.close();
    console.log('TTS player: resume, preview isolation, continuation, cancellation, sleep timer and text/audio anchors passed');
};
