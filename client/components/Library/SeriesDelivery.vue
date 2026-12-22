<template>
    <q-btn outline no-caps icon="la la-list" label="Тома и отправка" @click="load" />
    <q-dialog v-model="open" :persistent="sending">
        <q-card class="volume-dialog column no-wrap">
            <q-card-section class="row items-center no-wrap">
                <h2 class="text-h6 q-ma-none ellipsis">{{ series }}</h2>
                <q-space /><q-btn flat round icon="la la-times" aria-label="Закрыть" :disable="sending" v-close-popup />
            </q-card-section>
            <q-card-section class="scroll q-pt-none">
                <q-linear-progress v-if="loading" indeterminate />
                <template v-else-if="groups.length">
                    <p class="q-mb-sm">Книг в серии — {{ groups.length }} · Прочитано — {{ groups.filter(g => g.read).length }}</p>
                    <p v-if="!groups.some(g => g.number)">Нет номеров томов для проверки комплектности.</p>
                    <p v-else-if="gaps.length" class="volume-note">
                        Пропуски в нумерации — {{ gaps.join(', ') }}. Проверьте нумерацию издателя и ограничения профиля.
                    </p>
                    <p v-else>Пропусков до последнего известного тома нет.</p>
                    <q-select v-model="channel" dense outlined label="Куда отправить" :options="destinations" map-options emit-value
                        :disable="sending" @update:model-value="remaining" />
                    <div class="q-my-sm row q-gutter-xs">
                        <q-btn flat dense no-caps label="Оставшиеся" :disable="sending" @click="remaining" />
                        <q-btn flat dense no-caps label="Непрочитанные" :disable="sending" @click="select(g => !g.read)" />
                        <q-btn flat dense no-caps label="Снять выбор" :disable="sending" @click="select(() => false)" />
                    </div>
                    <p class="text-caption">«Оставшиеся» исключает прочитанные книги и уже отправленные выбранным способом. Для ZIP исключены также веб и OPDS. Перед отправкой проверьте издания и книги с одинаковыми номерами.</p>
                    <div v-for="group in groups" :key="group.key" class="volume-row">
                        <q-checkbox v-model="group.checked" :disable="sending" :label="(group.number ? '№ ' + group.number + ' · ' : '') + group.editions[0].title" />
                        <div class="volume-meta">
                            {{ group.editions[0].author }} · {{ group.read ? 'Прочитано' : 'Не прочитано' }}
                            · {{ group.channels.map(c => channels[c]).join(', ') || 'Нет выдач' }}
                            <select v-if="group.editions.length > 1" v-model="group.uid" :disabled="sending" aria-label="Выбрать издание">
                                <option v-for="item in group.editions" :key="item.uid" :value="item.uid">
                                    {{ [item.ext, item.lang, item.source, item.libid].filter(Boolean).join(' · ') }}
                                </option>
                            </select>
                            <span v-else> · {{ group.editions[0].ext }}</span>
                        </div>
                        <div v-if="group.failure" class="text-negative">{{ group.failure }}</div>
                    </div>
                </template>
            </q-card-section>
            <q-card-section class="q-py-sm">
                <div v-if="error" class="text-negative" role="alert">{{ error }}</div>
                <div v-if="status" role="status">{{ status }}</div>
                <q-linear-progress v-if="sending" :value="progress" />
                <div class="row items-center justify-between q-my-xs">
                    <span>Выбрано {{ selected.length }}</span>
                    <q-btn v-if="sending && channel !== 'archive'" flat no-caps label="Остановить после книги" @click="cancelled = true" />
                    <q-btn v-else no-caps color="primary" :disable="!selected.length || sending" :loading="sending"
                        :label="channel === 'archive' ? 'Скачать ZIP' : 'Отправить в ' + channels[channel]" @click="send" />
                </div>
            </q-card-section>
        </q-card>
    </q-dialog>
</template>
<script setup>
import {computed,getCurrentInstance,onBeforeUnmount,onDeactivated,ref} from 'vue';
import {channels,volumes} from './activityModel';
const props = defineProps({series:{type:String,required:true}});
const root = getCurrentInstance().proxy.$root;
const config = computed(() => root.$store.state.config);
const owner = config.value.currentUserId;
const open = ref(false), loading = ref(false), groups = ref([]), gaps = ref([]), error = ref(''), status = ref('');
const channel = ref('archive'), sending = ref(false), progress = ref(0), cancelled = ref(false);
const destinations = computed(() => [
    {label:'Скачать ZIP',value:'archive'},
    ...(config.value.telegramShareEnabled ? [{label:'Telegram',value:'telegram'}] : []),
    ...(config.value.emailShareEnabled ? [{label:'Email',value:'email'}] : []),
]);
const selected = computed(() => groups.value.filter(g => g.checked));
function stop() { cancelled.value = true; open.value = false; }
onBeforeUnmount(stop);
onDeactivated(stop);
function select(test) {
    status.value = '';
    for (const group of groups.value) group.checked = test(group);
}
function remaining() {
    const used = channel.value === 'archive' ? ['web','opds','archive'] : [channel.value];
    select(g => !g.read && !g.channels.some(c => used.includes(c)));
}
async function load() {
    open.value = loading.value = true;
    status.value = error.value = '';
    groups.value = [];
    channel.value = destinations.value[1]?.value || 'archive';
    try {
        const data = await root.api.activity('series', {name:props.series});
        const list = volumes(data.items);
        gaps.value = list.gaps;
        groups.value = list.groups.map(g => ({...g,uid:g.editions[0].uid}));
        remaining();
        if (!groups.value.length) status.value = 'Нет доступных книг в этой серии';
    } catch (e) { error.value = e.message; }
    finally { loading.value = false; }
}
async function send() {
    if (sending.value || !selected.value.length) return;
    const batch = [...selected.value];
    const dest = channel.value;
    sending.value = true;
    cancelled.value = false;
    progress.value = 0;
    status.value = error.value = '';
    try {
        if (owner !== config.value.currentUserId) throw new Error('Профиль изменился');
        if (dest === 'archive') {
            await root.api.downloadBatch({bookUids:batch.map(g => g.uid)}, row => { progress.value = row.total > 0 ? row.done / row.total : 0; });
            status.value = 'Архив подготовлен для скачивания';
            return;
        }
        let done = 0, failed = 0;
        for (const group of batch) {
            if (cancelled.value || owner !== config.value.currentUserId || !config.value.profileAuthorized) break;
            group.failure = '';
            status.value = 'Отправляется ' + (done + failed + 1) + ' из ' + batch.length;
            try {
                if (dest === 'telegram') await root.api.sendBookTelegram(group.uid);
                else await root.api.sendBookEmail(group.uid);
                if (!group.channels.includes(dest)) group.channels.push(dest);
                group.checked = false;
                done++;
            } catch (e) {
                group.failure = e.message;
                failed++;
            }
            progress.value = (done + failed) / batch.length;
        }
        status.value = 'Отправлено ' + done + ' из ' + batch.length + ' · ошибок ' + failed;
    } catch (e) { error.value = e.message; }
    finally { sending.value = false; }
}
</script>
<style scoped>
.volume-dialog { width:660px; max-width:96vw; max-height:90dvh; }
.volume-row { padding:.35rem 0 .65rem; border-top:1px solid #8884; overflow-wrap:anywhere; }
.volume-meta { margin-left:40px; font-size:.9em; }
.volume-meta select { display:block; max-width:100%; margin-top:.3rem; padding:.3rem; }
.volume-note { border-left:3px solid var(--q-primary); padding:.4rem .8rem; }
</style>
