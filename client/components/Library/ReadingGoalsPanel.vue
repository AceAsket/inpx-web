<template>
    <div ref="panel" class="reading-goals"></div>
</template>
<script setup>
import {ref,watch,onBeforeUnmount,inject} from 'vue';
import {libraryContextKey} from './libraryContext';
import mountGoals from './goals/panel';
import catalog from '../../../shared/reading-goals.json';
import './goals/panel.css';

const lib=inject(libraryContextKey);
const panel=ref(null);
const profile=()=>lib.settings.value.currentUserId || lib.config.value.currentUserId;
const artwork=require.context('./goals/art',false,/\.jpg$/);
let release;
watch([panel,profile],([node,owner])=>{
    release?.();release=null;
    if(!node || !owner)return;
    function check(){if(profile()!==owner)throw new Error('Профиль изменился');}
    release=mountGoals(node,catalog,{
        image:id=>artwork('./'+id+'.jpg'),
        request:async params=>{check();const data=await lib.api.request({action:'reading-goals',...params},30,{suppressProfileLogin:true,userId:owner});check();return data;},
        search:async title=>{
            check();
            const data=await lib.api.search('title',{title,limit:20,offset:0,del:'0'});
            check();
            return (data.found || []).flatMap(group=>group.books || []).map(book=>({...book,uid:book._uid}));
        },
        share:async text=>{if(navigator.share)await navigator.share({text});else if(navigator.clipboard){await navigator.clipboard.writeText(text);window.alert('Скопировано');}else window.prompt('Скопируйте текст',text);}
    });
},{flush:'post'});
onBeforeUnmount(()=>release?.());
</script>
<style scoped>
.reading-goals :deep(h3) {font-size: 17px; font-weight: 550; line-height: 1.4; margin: 16px 0 8px;}
.reading-goals :deep(h4) {font-size: 15px; font-weight: 550; line-height: 1.4; margin: 12px 0 6px;}
</style>
