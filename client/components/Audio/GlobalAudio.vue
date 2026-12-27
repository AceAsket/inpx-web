<template>
    <aside v-show="shown" class="global-audio" :class="{'global-audio--mini':mini}"
        :style="readerPalette" aria-label="Аудиоплеер"
        @keydown.esc.stop.prevent="minimize" @keydown.stop @keyup.stop @keypress.stop>
        <header class="ga-header">
            <button type="button" class="ga-info" :aria-label="mini ? 'Озвучка' : 'Показать плеер'" @click="show()">
                <span class="ga-art">
                    <img v-if="item?.cover && !imageFailed" :src="item.cover" alt="" @error="imageFailed=true"/>
                    <q-icon v-else name="la la-headphones" size="24px" />
                </span>
                <span class="ga-caption">
                    <strong>{{ item?.title || 'Аудиоплеер' }}</strong>
                    <small>{{ subtitle }}</small>
                </span>
            </button>
            <template v-if="mini">
                <button class="ga-icon ga-mini-back" type="button" :aria-label="device ? 'Предыдущая фраза' : 'Назад на 15 секунд'"
                    :disabled="!duration" @click="seekBy(-15)"><q-icon name="la la-undo" /><small v-if="!device">15</small></button>
                <button class="ga-icon ga-play" type="button" :aria-label="playLabel" :disabled="blocked" @click="toggle">
                    <q-spinner v-if="preparing"/><q-icon v-else :name="playing ? 'la la-pause' : 'la la-play'" />
                </button>
                <button class="ga-icon" type="button" :aria-label="forwardLabel" :disabled="!canNext" @click="skip(1)">
                    <q-icon name="la la-step-forward" /></button>
            </template>
            <button v-if="item" type="button" class="ga-icon ga-queue-toggle" aria-label="Очередь воспроизведения"
                :aria-pressed="queueOpen && !mini" @click="show(!queueOpen || mini)">
                <q-icon name="la la-list" /><small v-if="items.length>1">{{ items.length }}</small>
            </button>
            <button v-if="!mini && item" type="button" class="ga-icon" aria-label="Свернуть плеер" @click="minimize"><q-icon name="la la-minus" /></button>
            <button type="button" class="ga-icon" aria-label="Закрыть и остановить озвучку" title="Остановить и очистить очередь" @click="close">
                <q-icon name="la la-times" />
            </button>
        </header>
        <div v-if="item" class="ga-timeline">
            <span v-if="!mini">{{ stamp(position) }}</span>
            <input aria-label="Позиция воспроизведения" type="range" min="0" :max="duration || 1" :step="device ? 1 : 0.1"
                :disabled="!duration" :value="position" :style="{'--ga-progress':fraction+'%'}"
                @input="scrub=Number($event.target.value)" @change="seekTo(Number($event.target.value))" @pointercancel="scrub=null"/>
            <span v-if="!mini">{{ stamp(duration) }}</span>
        </div>
        <div v-if="!mini && item" class="ga-controls">
            <button type="button" class="ga-icon" :aria-label="backLabel" :title="backLabel" :disabled="!canPrev" @click="skip(-1)">
                <q-icon name="la la-step-backward" /></button>
            <button v-if="!device" type="button" class="ga-icon ga-seconds" aria-label="Назад на 15 секунд" :disabled="!duration" @click="seekBy(-15)">
                <q-icon name="la la-undo"/><small>15</small></button>
            <button type="button" class="ga-icon ga-play" :aria-label="playLabel" :title="playLabel" :disabled="blocked" @click="toggle">
                <q-spinner v-if="preparing"/><q-icon v-else :name="playing ? 'la la-pause' : 'la la-play'" />
            </button>
            <button v-if="!device" type="button" class="ga-icon ga-seconds" aria-label="Вперёд на 15 секунд" :disabled="!duration" @click="seekBy(15)">
                <q-icon :name="laRedoSolid"/><small>15</small></button>
            <button type="button" class="ga-icon" :aria-label="forwardLabel" :title="forwardLabel" :disabled="!canNext" @click="skip(1)">
                <q-icon name="la la-step-forward" /></button>
        </div>
        <div v-show="!mini" class="ga-body">
            <div v-show="!queueOpen && item">
                <button v-if="item?.book && !matching" class="ga-return" type="button" @click="returnToReader()">
                    <q-icon name="la la-book-open" /> Открыть книгу
                </button>
                <p v-if="loadError" role="alert">{{ loadError }}</p>
                <component :is="speechComponent" v-if="device" ref="engine" :key="item.id" :html="item.html" :source-key="item.sourceKey"
                    :scope-key="item.scope" :title="item.title" :language="item.language" :reader-ready="ready"
                    :silero-enabled="!!(ready && reader.serverSpeechAvailable)" :server-tts-label="config.ttsProvider==='openai' ? 'TTS · MP3' : 'Silero · MP3'"
                    @use-silero="reader?.useSileroAudio()" @listen-here="listenHere" @follow-anchor="follow" @finished="finished" />
                <component :is="audioComponent" v-else-if="item" ref="engine" :key="item.recording ? 'files' : item.id"
                    :book-uid="item.uid" :recording="item.recording" :title="item.title" :author="item.author" :cover="item.cover"
                    :follow-ready="ready" :browser-speech-available="!!(ready && reader.browserSpeechSupported)"
                    @use-browser="reader?.useBrowserAudio()" @listen-here="listenHere" @read-here="returnToReader"
                    @follow-anchor="follow" @finished="finished" @skip="skip" @stop="close" />
            </div>
            <section v-if="queueOpen || !item" class="ga-queue" aria-label="Очередь">
                <div v-if="items.length" class="ga-heading">
                    <strong>Очередь · {{ items.length }}</strong>
                    <button class="ga-text-button" type="button" @click="show()">К плееру</button>
                </div>
                <ol v-if="items.length">
                    <li v-for="(row,i) in items" :key="row.id" :class="{'ga-selected':row===item}">
                        <button class="ga-select" type="button" :aria-current="row===item ? 'true' : undefined"
                            @click="row===item ? show() : select(row,true)">
                            <q-icon v-if="row===item" name="la la-volume-up"/><span v-else>{{ i+1 }}</span>
                            <span class="ga-caption"><strong>{{ row.title }}</strong><small>{{ row.author || sourceName(row) }}</small></span>
                        </button>
                        <button v-if="i>0" class="ga-icon" type="button" :aria-label="'Выше в очереди · '+row.title" @click="move(i)"><q-icon name="la la-arrow-up"/></button>
                        <button v-if="row!==item" class="ga-icon" type="button" :aria-label="'Убрать из очереди · '+row.title" @click="remove(row)"><q-icon name="la la-times"/></button>
                    </li>
                </ol>
                <p v-else>Выберите одну или несколько аудиозаписей. Для озвучки текста откройте книгу и нажмите на наушники в читалке.</p>
            </section>
            <div class="ga-files">
                <input v-if="shown" ref="fileInput" type="file" hidden multiple accept="audio/*,.m4b,.opus,.flac,.ogg,.m4a,.mp3,.wav" @change="chooseFiles"/>
                <button class="ga-text-button" type="button" @click="fileInput.click()">
                    <q-icon name="la la-plus" /> {{ item ? 'Добавить аудиофайлы' : 'Открыть аудиофайлы' }}
                </button>
                <small v-if="queueOpen || !item">Файлы остаются на устройстве. После перезагрузки выберите их заново, чтобы продолжить с сохранённого места.</small>
            </div>
        </div>
    </aside>
</template>

<script setup>
import {computed, nextTick, onBeforeUnmount, onMounted, ref, shallowRef, watch} from 'vue';
import {useRoute, useRouter} from 'vue-router';
import {useStore} from 'vuex';
import {laRedoSolid} from '@quasar/extras/line-awesome';
import uiThemes from '../../../shared/UiThemes';
import {bookUid,coverUrl} from '../Library/libraryModel';

const props = defineProps({enabled:Boolean});
const emit = defineEmits(['docked']);
const store = useStore(), route = useRoute(), router = useRouter();
const config = computed(()=>store.state.config || {});
const settings = computed(()=>store.state.settings || {});
const identity = computed(()=>JSON.stringify([config.value.rootPathStatic, settings.value.currentUserId || config.value.currentUserId,
    !!config.value.profileAuthorized, settings.value.profileAccessToken, settings.value.accessToken]));
const reader = shallowRef(null), engine = shallowRef(null), fileInput = ref(null);
const audioComponent = shallowRef(null), speechComponent = shallowRef(null), loadError = ref('');
const items = shallowRef([]), item = shallowRef(null);
const shown = ref(false), mini = ref(false), queueOpen = ref(false), imageFailed = ref(false);
const scrub = ref(null);
let serial = 0, selection = 0, pendingRead = null;

const current = computed(()=>items.value.indexOf(item.value));
const device = computed(()=>item.value?.kind==='device');
// The player lives outside the reader and stays mounted when the user leaves the book.
const readerPalette = computed(()=>{
    const r = reader.value;
    if (!r?.readerActive || r.scanDocument) return null;
    const palette = r.readerDialogStyle;
    const accent = uiThemes.normalizeHex(palette['--reader-accent']);
    return {
        ...palette,
        // E-Ink uses HSL ink. Older browsers can use its contrasting paper color.
        '--ga-on':accent ? uiThemes.bestTextOn(accent) : 'var(--ga-contrast, var(--reader-surface))',
        colorScheme:r.isDarkReaderTheme ? 'dark' : 'light',
    };
});
const matching = computed(()=>{
    const r = reader.value, row = item.value;
    if (!r?.readerActive || !row || row.recording || r.scanDocument) return false;
    return row.book ? route.path==='/reader' && r.bookUid===row.uid : r.readerSourceKey===row.sourceKey;
});
const ready = computed(()=>matching.value && !reader.value.loading && !!reader.value.readerHtml &&
    (!reader.value.isPagedMode || (!reader.value.isPagedBuildPending && reader.value.pagedPages.length>0)));
const playing = computed(()=>device.value ? engine.value?.status==='speaking' : engine.value?.playing);
const preparing = computed(()=>!!(engine.value?.busy || engine.value?.planLoading || (item.value && !engine.value && !loadError.value)));
const blocked = computed(()=>!engine.value || preparing.value || (device.value
    ? !engine.value.parts?.length : !engine.value.src && engine.value.supportsOptions && engine.value.tuningDirty));
const playLabel = computed(()=>playing.value ? 'Пауза' : 'Воспроизвести');
const duration = computed(()=>device.value ? Math.max(0,(engine.value?.parts?.length || 0)-1) : engine.value?.duration || 0);
const position = computed(()=>scrub.value ?? (device.value ? Math.min(engine.value?.index || 0,duration.value) : engine.value?.elapsed || 0));
const fraction = computed(()=>duration.value ? Math.min(100,position.value*100/duration.value) : 0);
const segment = computed(()=>device.value ? engine.value?.index || 0 : engine.value?.activeChapter || 0);
const segments = computed(()=>{
    const e = engine.value;
    if (!e) return 0;
    if (device.value) return e.parts?.length || 0;
    return e.mode==='book' || e.isPreview ? 0 : e.chapters?.length || 0;
});
const canPrev = computed(()=>!preparing.value && (segment.value>0 || current.value>0));
const canNext = computed(()=>!preparing.value && (segment.value+1<segments.value || current.value+1<items.value.length));
const backLabel = computed(()=>segment.value>0 ? (device.value ? 'Предыдущая фраза' : 'Предыдущий фрагмент') : 'Предыдущая запись');
const forwardLabel = computed(()=>segment.value+1<segments.value ? (device.value ? 'Следующая фраза' : 'Следующий фрагмент') : 'Следующая запись');

function sourceName(row) {
    if (row.recording) return row.recording.file ? 'На устройстве' : 'Аудиокнига';
    return row.kind==='device' ? 'Голос устройства' : 'Озвучка книги';
}
function stamp(value) {
    if (device.value) return String(Math.round(value)+1);
    const n = Math.max(0, Math.floor(value || 0));
    const pad = x => String(x).padStart(2,'0');
    return (n>=3600 ? Math.floor(n/3600)+':' : '')+pad(Math.floor(n/60)%60)+':'+pad(n%60);
}
const subtitle = computed(()=>{
    const row = item.value, e = engine.value;
    if (!row) return 'Книги и файлы с устройства';
    if (loadError.value) return loadError.value;
    if (preparing.value) return 'Готовим озвучку…';
    if (e?.error && mini.value) return e.error;
    if (device.value && segments.value) return 'Фраза '+Math.min(segment.value+1,segments.value)+' из '+segments.value;
    if (e?.isPreview) return 'Проба голоса';
    if (segments.value) return (e.mode==='online' ? 'Фрагмент ' : 'Глава ')+(segment.value+1)+' / '+segments.value+' · '+(e.chapters[segment.value]?.title || row.author || '');
    if (mini.value && duration.value) return stamp(position.value)+' / '+stamp(duration.value)+' · '+e.rate+'×';
    return row.author || sourceName(row);
});

function attach(instance) { reader.value = instance; }
function detach(instance) { if (reader.value===instance) reader.value = null; }
function follow(anchor) { if (ready.value) reader.value.followReaderAudio(anchor); }
function listenHere() { if (ready.value) reader.value.listenFromReader(item.value.kind); }
function applyRead() {
    if (!ready.value || !pendingRead || pendingRead.id!==item.value.id) return;
    const {anchor} = pendingRead;
    pendingRead = null;
    reader.value.readFromAudio(anchor);
}
async function returnToReader(anchor) {
    const row = item.value;
    if (!row?.book) return;
    pendingRead = anchor ? {id:row.id, anchor} : null;
    minimize();
    if (!matching.value) await router.push({path:'/reader',query:{bookUid:row.uid}});
    await nextTick();
    applyRead();
}
watch(ready, value=>{
    if (!value) return;
    applyRead();
    if (device.value) engine.value?.followCurrentPhrase?.();
},{flush:'post'});

function show(queue = false) {
    if (!props.enabled) return;
    shown.value = true; mini.value = false; queueOpen.value = queue;
}
function minimize() {
    if (!item.value) { close(); return; }
    mini.value = true; queueOpen.value = false;
}
function close() {
    selection++;
    pendingRead = null;
    engine.value?.close();
    shown.value = false; mini.value = false; queueOpen.value = false;
    item.value = null; items.value = []; scrub.value = null;
}
function resumePanel(instance) {
    if (!matching.value || instance!==reader.value) return false;
    instance.useBrowserSpeech = device.value;
    show();
    return true;
}
async function select(row, start=false, anchor=null, automatic=false) {
    if (!row || !props.enabled) return;
    const token = ++selection;
    const previous = engine.value;
    // Transfer a timed sleep deadline across tracks without starting a new interval.
    const deadline = previous?.sleepTimer?.deadline || previous?.sleepDeadline;
    const minutes = previous?.sleepChoice || previous?.sleepMinutes;
    const rate = automatic && previous?.recording ? previous.rate : null;
    const volume = previous?.volume;
    const wasMini = mini.value;
    pendingRead = null;
    previous?.close();
    item.value = row; scrub.value = null; imageFailed.value = false; loadError.value = '';
    show();
    if (automatic && wasMini) minimize();
    try {
        if (row.kind==='device') speechComponent.value ??= (await import('../Reader/ReaderBrowserSpeech.vue')).default;
        else audioComponent.value ??= (await import('../Reader/ReaderAudio.vue')).default;
    } catch {
        if (token===selection) loadError.value = 'Не удалось загрузить плеер. Обновите страницу и повторите попытку.';
        return;
    }
    await nextTick();
    if (token!==selection || !engine.value) return;
    const e = engine.value;
    if (volume!=null && !device.value) e.setVolume(volume);
    if (deadline) {
        if (device.value) {
            e.sleepMinutes = Number(minutes); e.armSleep(); e.sleepDeadline = deadline;
        } else {
            e.sleepChoice = String(minutes); e.setSleep(); e.sleepTimer.deadline = deadline;
        }
        if (e.checkSleep()) { start = false; anchor = null; }
    }
    if (anchor) await e.openAt(anchor);
    else await e.open(start,rate);
}
function replace(row, start, anchor) {
    // Keep played entries behind the cursor and retain at most one HTML source.
    const list = [...items.value];
    list.splice(Math.max(0,current.value),1,row);
    items.value = list.filter(entry=>entry===row || (entry.uid!==row.uid &&
        !(row.kind==='device' && entry.kind==='device')));
    return select(row,start,anchor);
}
async function openReader(r,kind,anchor=null) {
    if (reader.value!==r || !r.readerActive || r.scanDocument || !r.readerHtml) return;
    if (matching.value && item.value.kind===kind) {
        show();
        if (anchor) await engine.value?.openAt(anchor);
        return;
    }
    const uid = r.bookUid || r.readerSourceKey;
    await replace({id:++serial,kind,uid,book:!!r.bookUid,title:r.title,author:r.authorLine,
        cover:r.bookUid ? coverUrl({bookUid:uid},config.value.rootPathStatic) : r.coverSrc,
        sourceKey:r.readerSourceKey,scope:r.currentUserId+':'+!!config.value.profileAuthorized,
        language:r.readerLanguage,html:kind==='device' ? r.readerHtml : ''},false,anchor);
}
function openBook(book, queue=false, url='') {
    const uid = bookUid(book);
    if (!uid || !props.enabled) return;
    const existing = items.value.find(row=>row.uid===uid);
    if (existing===item.value) { show(queue); return; }
    if (existing && !queue) return select(existing,true);
    const row = existing || {id:++serial,kind:url?'file':'tts',uid,book:!url,title:book.title,author:book.author,
        cover:coverUrl({bookUid:uid},config.value.rootPathStatic),recording:url ? {url} : null};
    if (!queue) return replace(row,true);
    if (!existing) items.value = [...items.value,row];
    if (!item.value) select(row);
    show(true);
}
function openPrepared(notice) {
    if (!props.enabled) return;
    const uid = 'audio:'+notice.jobId;
    if (item.value?.uid===uid) { show(); return; }
    const book = items.value.find(row=>row.uid===notice.bookUid);
    return replace({id:++serial,kind:'file',uid,title:book?.title || notice.body || notice.title,
        cover:notice.bookUid ? coverUrl(notice,config.value.rootPathStatic) : '',recording:{url:notice.url}},true);
}
function chooseFiles(event) {
    const files = Array.from(event.target.files || []);
    event.target.value = '';
    if (!props.enabled || !files.length) return;
    const added = files.map(file=>({id:++serial,kind:'file',uid:JSON.stringify([file.name,file.size,file.lastModified]),
        title:file.name, recording:{file}}));
    items.value = [...items.value,...added];
    if (!item.value) select(added[0],true);
    else show(true);
}
function move(index) {
    const list = [...items.value];
    list.splice(index-1,0,...list.splice(index,1));
    items.value = list;
}
function remove(row) { if (row!==item.value) items.value = items.value.filter(entry=>entry!==row); }
function finished() {
    if (items.value[current.value+1]) select(items.value[current.value+1],true,null,true);
}
function toggle() { if (!blocked.value) engine.value.toggle(); }
function skip(direction) {
    if (direction<0 ? !canPrev.value : !canNext.value) return;
    const index = segment.value+direction;
    if (index>=0 && index<segments.value) {
        if (device.value) engine.value.seek(direction);
        else engine.value.goChapter(index);
    } else select(items.value[current.value+direction],true,null,true);
}
function seekTo(value) {
    scrub.value = null;
    if (device.value) engine.value.speech?.seek(value);
    else engine.value?.seekTo(value);
}
function seekBy(value) {
    if (device.value) engine.value.seek(Math.sign(value));
    else engine.value?.seek(value);
}
watch(()=>route.fullPath,()=>{
    if (shown.value) minimize();
    if (route.query.bookUid!==item.value?.uid) pendingRead = null;
});
watch(mini,value=>emit('docked',value));
watch(identity,close,{flush:'sync'});
watch(()=>props.enabled,value=>{ if (!value) close(); },{flush:'sync'});
watch(()=>config.value.ttsEnabled,value=>{
    if (value===false && items.value.some(row=>row.kind==='tts')) close();
});
onMounted(()=>window.addEventListener('pagehide',close));
onBeforeUnmount(()=>{window.removeEventListener('pagehide',close);close();});
defineExpose({attach,detach,show,close,openBook,openPrepared,openReader,resumePanel});
</script>

<style src="./globalAudio.css"></style>
