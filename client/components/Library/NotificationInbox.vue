<template>
    <DialogSurface :model-value="true" variant="notifications" @update:model-value="emit('close')">
        <template #header>Уведомления</template>
        <div class="inbox">
            <q-btn flat no-caps align="left" icon="la la-star" :label="'Новинки по подпискам · ' + bookCount" @click="emit('favorites')" />
            <p v-if="error" role="alert">{{ error }}</p>
            <q-btn v-if="error" flat no-caps label="Повторить" :disable="busy" @click="load()" />
            <p v-if="!page && busy" role="status">Загружаем уведомления…</p>
            <template v-if="page">
                <div v-if="page.admin" class="inbox-tabs" role="group" aria-label="Раздел уведомлений">
                    <q-btn v-for="tab in tabs" :key="tab.id" flat no-caps :aria-pressed="scope === tab.id" :label="tab.label" @click="scope = tab.id" />
                </div>
                <p v-if="!shown.length" class="inbox-empty">В этом разделе пока нет непросмотренных уведомлений.</p>
                <article v-for="row in shown" :key="row.id" class="inbox-row">
                    <div class="inbox-text">
                        <small>{{ labels[row.kind] }}</small><strong>{{ row.title }}</strong>
                        <span v-if="row.body">{{ row.body }}</span>
                        <q-btn v-if="actions[row.kind]" dense flat no-caps :label="actions[row.kind]" :disable="busy" @click="act(row)" />
                        <audio v-if="audio?.id === row.id" controls :src="audio.url" />
                    </div>
                    <q-btn dense round flat icon="la la-check" :aria-label="'Отметить просмотренным: ' + row.title" :disable="busy" @click="seen([row.id])" />
                </article>
                <q-btn v-if="shown.length > 1" flat no-caps label="Отметить показанные просмотренными" :disable="busy" @click="seen(shown.map(r => r.id))" />
                <details>
                    <summary>Какие уведомления показывать</summary>
                    <label v-for="category in page.categories" :key="category.kind">
                        <input type="checkbox" :checked="category.enabled" :disabled="busy" @change="load('settings',{kind:category.kind,enabled:$event.target.checked})" />
                        {{ category.label }}
                    </label>
                </details>
                <details v-if="page.admin">
                    <summary>Отправить сообщение читателям</summary>
                    <form @submit.prevent="announce">
                        <label>Получатель<select v-model="recipient" required>
                            <option disabled value="">Выберите получателя</option><option value="*">Все профили</option>
                            <option v-for="user in page.recipients" :key="user.id" :value="user.id">{{ user.name }}</option>
                        </select></label>
                        <label>Сообщение<textarea v-model.trim="body" rows="3" maxlength="1000" required /></label>
                        <q-btn type="submit" outline no-caps label="Отправить" :disable="busy || !body || !recipient" />
                        <span role="status">{{ sent }}</span>
                    </form>
                </details>
            </template>
        </div>
    </DialogSurface>
</template>
<script setup>
import {computed, inject, onBeforeUnmount, onMounted, ref} from 'vue';
import DialogSurface from '../share/DialogSurface.vue';
import {libraryContextKey} from './libraryContext';
import {profileLoginError} from './libraryModel';
defineProps({bookCount:Number});
const emit = defineEmits(['count','close','favorites','settings']);
const {api} = inject(libraryContextKey);
const page = ref(null), busy = ref(false), error = ref(''), audio = ref(null);
const body = ref(''), recipient = ref(''), sent = ref('');
const tabs = [{id:'all',label:'Все'},{id:'personal',label:'Личные'},{id:'server',label:'Сервер'}];
const scope = ref('all');
const shown = computed(() => (page.value?.notifications || []).filter(row => scope.value === 'all' ||
    page.value.categories.some(c => c.kind === row.kind && c.scope === scope.value)));
const labels = computed(() => Object.fromEntries((page.value?.categories || []).map(c => [c.kind,c.label])));
const actions = {audio:'Слушать',archive:'Скачать ZIP',delivery:'Повторить отправку',storage:'Открыть настройки',index:'Открыть настройки',backup:'Открыть настройки',integration:'Открыть настройки',security:'Открыть настройки',update:'Посмотреть выпуск'};
let active = true;
let timer;
function refresh() {if (active && !document.hidden && !busy.value) load();}
onBeforeUnmount(() => {active = false; clearInterval(timer); document.removeEventListener('visibilitychange',refresh);});
onMounted(() => {load(); timer = setInterval(refresh,60000); document.addEventListener('visibilitychange',refresh);});
async function load(operation = 'list', payload = {}) {
    if (busy.value) return false;
    busy.value = true; error.value = '';
    try {
        const next = await api.notifications(operation,payload);
        if (!active) return false;
        page.value = next; emit('count',next.notificationCount);
        return true;
    } catch (e) {
        if (active && profileLoginError(e)) {page.value = null; emit('count',0); emit('close');}
        else if (active) error.value = e.message;
        return false;
    }
    finally {busy.value = false;}
}
const seen = ids => load('seen',{ids});
async function announce() {
    sent.value = '';
    if (await load('announce',{body:body.value,recipient:recipient.value})) {
        sent.value = 'Сообщение отправлено'; body.value = ''; recipient.value = '';
    }
}
async function act(row) {
    if (busy.value) return;
    if (['storage','index','backup','integration','security'].includes(row.kind)) return emit('settings');
    if (row.kind === 'update') {
        window.open('https://github.com/AceAsket/inpx-web/releases','_blank','noopener,noreferrer');
        return;
    }
    busy.value = true; error.value = '';
    try {
        if (row.kind === 'delivery') {
            if (row.channel === 'Telegram') await api.sendBookTelegram(row.bookUid,row.format);
            else await api.sendBookEmail(row.bookUid,row.format);
            if (active) {busy.value = false; await seen([row.id]);}
        } else if (row.kind === 'audio') {
            const result = await api.getReaderAudioStatus(row.jobId);
            if (!result.url) throw Error('Аудиофайл недоступен. Откройте книгу и подготовьте озвучку ещё раз.');
            if (active) audio.value = {id:row.id,url:result.url};
        } else if (row.kind === 'archive') {
            const url = new URL(row.url,location.origin);
            if (row.expires > Date.now() && url.origin === location.origin && /\/batch\/[\w-]+$/.test(url.pathname)) {
                const check = await fetch(url.href,{method:'HEAD',credentials:'same-origin',cache:'no-store'});
                if (!active) return;
                if (check.ok) {
                    const link = document.createElement('a'); link.href = url.href; link.download = 'books.zip'; link.click(); return;
                }
                if (check.status !== 404) throw Error('Не удалось получить ZIP (HTTP ' + check.status + ')');
            }
            await api.downloadBatch({series:row.series});
        }
    } catch (e) {if (active) error.value = e.message;}
    finally {busy.value = false;}
}
</script>
<style scoped>
.inbox {display:grid; gap:12px; min-width:0}
.inbox-tabs {display:flex; flex-wrap:wrap; gap:4px}
.inbox-tabs [aria-pressed=true] {background:var(--app-surface-2);color:var(--app-primary)}
.inbox-row {display:flex; align-items:flex-start; gap:12px; border-top:1px solid var(--app-border); padding:12px 0}
.inbox-text, .inbox form {display:grid; gap:6px; min-width:0; flex:1; overflow-wrap:anywhere; justify-items:start}
.inbox-text span {white-space:pre-wrap}
.inbox small, .inbox-empty {color:var(--app-muted)}
.inbox details {border-top:1px solid var(--app-border); padding-top:10px}
.inbox summary {cursor:pointer; padding:6px 0}
.inbox label {display:block; padding:4px 0}
.inbox form, .inbox form label, .inbox select, .inbox textarea {width:100%; box-sizing:border-box}
.inbox select, .inbox textarea {display:block; padding:8px; background:var(--app-surface); color:inherit; border:1px solid var(--app-border); border-radius:6px}
.inbox audio {max-width:100%}
</style>
