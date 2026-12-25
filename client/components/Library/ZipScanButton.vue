<template>
    <q-btn v-if="available" no-caps :outline="!compact" :flat="compact" :dense="compact"
        :icon="compact ? 'la la-file-archive' : undefined" :label="compact ? undefined : label"
        aria-live="polite" :aria-label="label" :title="unsupported ? label : 'Проверить ZIP и открыть PDF или DjVu'"
        :loading="busy" :disable="unsupported" @click.stop="check" />
</template>

<script setup>
import {computed, getCurrentInstance, onBeforeUnmount, ref, watch} from 'vue';
import {useStore} from 'vuex';
import {useRoute, useRouter} from 'vue-router';
import {bookUid} from './libraryModel';

const props = defineProps({book:{type:Object, required:true}, compact:Boolean});
const emit = defineEmits(['open']);
const store = useStore(), route = useRoute(), router = useRouter();
const root = getCurrentInstance().proxy.$root;
const uid = computed(()=>bookUid(props.book));
const available = computed(()=>uid.value && !props.book.unavailable && !props.book.discoveryMissingLocal &&
    store.state.config.onlineReaderEnabled && store.state.config.scanReaderEnabled);
const unsupported = ref(false), busy = ref(false);
const label = computed(()=>unsupported.value ? 'Нет PDF или DjVu' : 'Проверить ZIP');
let pending;
function reset() {
    pending?.abort();
    pending = null;
    busy.value = false;
    unsupported.value = false;
}
onBeforeUnmount(reset);
watch([uid, available, ()=>route.fullPath, ()=>store.state.settings.currentUserId,
    ()=>store.state.settings.profileAccessToken],reset,{flush:'sync'});

async function check() {
    if (!available.value || pending) return;
    const controller = new AbortController();
    const {signal} = controller;
    pending = controller;
    busy.value = true;
    try {
        const {url,headers} = root.api.readerHttpSource(uid.value);
        const source = new URL(url,document.baseURI);
        if (source.origin!==location.origin) throw new Error('Адрес читалки должен принадлежать серверу библиотеки.');
        source.searchParams.set('scan','probe');
        const response = await fetch(source,{headers,signal,credentials:'same-origin',cache:'no-store',redirect:'error'});
        const data = await response.json().catch(()=>null);
        signal.throwIfAborted();
        if (response.status===503) throw new Error('Сервер занят. Повторите попытку чуть позже.');
        if (!response.ok || typeof data?.supported!=='boolean') throw new Error(data?.error || 'Не удалось проверить содержимое ZIP.');
        if (!data.supported) {
            unsupported.value = true;
            if (props.compact) root.stdDialog.alert('В ZIP не найден доступный PDF или DjVu.','Содержимое архива');
            return;
        }
        const bookUid = uid.value;
        emit('open');
        await router.push({path:'/reader',query:{bookUid}});
    } catch (error) {
        if (!signal.aborted) root.stdDialog.alert(error.message,'Не удалось открыть ZIP');
    } finally {
        if (pending===controller) { pending = null; busy.value = false; }
    }
}
</script>
