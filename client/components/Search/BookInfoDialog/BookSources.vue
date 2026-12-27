<template>
    <section v-if="editions || Object.keys(services).length" class="book-sources q-pa-sm">
        <template v-if="editions">
            <p v-if="!loading && !error && !items.length">
                Других изданий с тем же автором и названием нет.
            </p>
            <div v-for="item in items" :key="item.uid" class="source-row">
                <div>
                    <strong>{{ item.ext?.toUpperCase() }} · {{ item.lang || 'язык не указан' }}</strong>
                    <div>{{ [item.source, item.libid && '#' + item.libid, item.date, item.series, size(item.size)].filter(Boolean).join(' · ') }}</div>
                    <span v-if="item.percent != null">Прочитано {{ progressPercent(item.percent) }}%</span>
                </div>
                <span v-if="item.uid === uid">Открыто</span>
                <q-btn v-else outline dense no-caps label="Открыть" color="primary" @click="$emit('open', item.uid)" />
            </div>
            <p v-if="limited">
                Проверены первые 1000 совпадений по названию.
            </p>
        </template>
        <template v-else>
            <div class="row items-center q-gutter-sm">
                <span>Отзывы в интернете</span>
                <q-btn
                    v-for="(label, name) in services" :key="name" dense no-caps color="primary"
                    :outline="name !== provider" :label="label" :disable="loading" @click="search(name)"
                />
            </div>
            <p class="q-mt-sm">
                При поиске сервер передаст название книги выбранному сайту.
            </p>
            <template v-if="selected">
                <q-btn flat dense no-caps icon="la la-angle-left" label="Выбрать другое произведение" :disable="loading" @click="forget" />
                <h3>{{ selected.title || selected.original }} · {{ selected.author }}</h3>
                <p>{{ rating(selected) }}</p>
                <details v-for="(item, index) in reviews" :key="page + '-' + index">
                    <summary>{{ item.author || 'Читатель' }} · {{ item.date?.slice(0, 10) }} {{ item.score ? ' · ' + item.score + '/' + scale : '' }}</summary>
                    <p class="external-text">
                        {{ item.text }}
                    </p>
                </details>
                <p v-if="!reviews.length && !loading && !error">
                    На этой странице нет отзывов.
                </p>
                <div v-if="page > 1 || limited" class="row items-center q-gutter-sm">
                    <q-btn dense flat no-caps label="Назад" :disable="page === 1 || loading" @click="show(selected, page - 1)" />
                    <span>{{ page }}</span>
                    <q-btn dense flat no-caps label="Далее" :disable="!limited || loading || page >= 100" @click="show(selected, page + 1)" />
                </div>
            </template>
            <template v-else-if="provider">
                <p v-if="!items.length && !loading && !error">
                    Совпадений нет.
                </p>
                <div v-for="item in items" :key="item.id" class="source-row">
                    <div>
                        <strong>{{ item.title || item.original }}</strong>
                        <div>{{ [item.author, item.year, rating(item)].filter(Boolean).join(' · ') }}</div>
                    </div>
                    <q-btn dense outline no-caps label="Отзывы" :disable="loading" @click="show(item, 1)" />
                </div>
            </template>
        </template>
        <div v-if="loading" role="status">
            <q-spinner /> Поиск…
        </div>
        <div v-if="error" role="alert">
            {{ error }}
        </div>
    </section>
</template>
<script setup>
import {computed, getCurrentInstance, onMounted, ref} from 'vue';
import {progressPercent} from '../../Library/libraryModel';
const props = defineProps({uid:{type:String, required:true}, editions:Boolean});
defineEmits(['open']);
const root = getCurrentInstance().proxy.$root;
const api = root.api;
const services = computed(() => Object.fromEntries(Object.entries({fantlab:'FantLab', litres:'ЛитРес'})
    .filter(([name]) => root.$store.state.config.reviewProviders?.[name])));
function workKey() {
    const config = root.$store.state.config;
    return ['inpx.work', location.pathname.split('/')[1], config.currentUserId, provider.value, props.uid].map(encodeURIComponent).join(':');
}
const items = ref([]), reviews = ref([]), provider = ref(''), selected = ref(null);
const loading = ref(false), limited = ref(false), error = ref(''), page = ref(1);
const scale = computed(() => provider.value === 'fantlab' ? 10 : 5);
function size(value) {
    return value > 0 ? (value / 1048576).toFixed(2) + ' МиБ' : '';
}
function rating(item) {
    return Number(item.score) > 0 ? [Number(item.score).toFixed(2) + '/' + scale.value, item.votes && item.votes + ' оценок'].filter(Boolean).join(' · ') : 'Нет оценок';
}
async function load(params, target) {
    loading.value = true;
    error.value = '';
    limited.value = false;
    target.value = [];
    try {
        const result = await api.request({action:props.editions ? 'get-editions' : 'external-reviews',
            bookUid:props.uid, provider:provider.value, ...params}, 30);
        target.value = result.items || [];
        limited.value = result.limited || result.more;
    } catch (e) { error.value = e.message; }
    finally { loading.value = false; }
}
function forget() {
    selected.value = null;
    error.value = '';
    try { localStorage.removeItem(workKey()); } catch { /* private browsing */ }
}
async function search(name) {
    provider.value = name;
    selected.value = null;
    await load({}, items);
    if (root.$store.state.config.profileAuthorized) {
        try {
            const previous = localStorage.getItem(workKey());
            const item = items.value.find(row => String(row.id) === previous);
            if (item) await show(item, 1);
        } catch { /* private browsing */ }
    }
}
function show(item, number) {
    if (root.$store.state.config.profileAuthorized) {
        try { localStorage.setItem(workKey(), String(item.id)); } catch { /* private browsing */ }
    }
    selected.value = item;
    page.value = number;
    return load({workId:item.id, page:number}, reviews);
}
onMounted(() => { if (props.editions) load({}, items); });
</script>
<style scoped>
.book-sources { overflow-wrap:anywhere; }
.source-row { display:flex; gap:1rem; align-items:center; justify-content:space-between; }
.source-row, details { padding:.65rem 0; border-bottom:1px solid #8884; }
summary { cursor:pointer; }
.external-text { white-space:pre-line; margin:.6rem 0; }
</style>
