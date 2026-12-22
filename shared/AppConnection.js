function serverUrl(origin,rootPath='') {
    const url=new URL(origin);
    if(!['http:','https:'].includes(url.protocol)||url.username||url.password)throw new Error('Некорректный адрес сервера');
    url.pathname='/' + String(rootPath).replace(/^\/+|\/+$/g,'') + '/';
    url.pathname=url.pathname.replace(/\/{2,}/g,'/');url.search='';url.hash='';
    return url.href;
}
function usableHost(hostname) {
    const host=hostname.toLowerCase().replace(/\.$/,'');
    return !!host && !['localhost','*','[::]','[::1]','0.0.0.0','255.255.255.255'].includes(host)
        && !host.endsWith('.localhost') && !/^(?:127\.|169\.254\.|22[4-9]\.|23\d\.)/.test(host)
        && !/^\[(?:fe[89ab]|ff|::ffff:(?:7f[\da-f]{2}:|0:0\]))/.test(host);
}
function connectionUrls(origin,rootPath,options={}) {
    if(options.url) {
        const url=new URL(options.url);
        qrPayload(url.href);
        if(!url.pathname.endsWith('/'))url.pathname+='/';
        return [url.href];
    }
    const url=new URL(serverUrl(origin,rootPath));
    if(usableHost(url.hostname))return [url.href];
    if(options.loopbackOnly)return [];
    return (options.addresses || []).map(ip=>{
        const candidate=new URL(url.href);
        candidate.hostname=ip.includes(':')?'['+ip+']':ip;
        return candidate;
    }).filter(candidate=>usableHost(candidate.hostname)).map(candidate=>candidate.href);
}
function opdsUrl(address, rootPath, opdsRoot) {
    const url = new URL(address);
    const root = new URL(serverUrl(url.origin, rootPath)).pathname.slice(0, -1);
    const path = url.pathname.replace(/\/+$/, '');
    // The web UI and OPDS are sibling mounts. Preserve an external proxy prefix.
    const prefix = root && path.endsWith(root) ? path.slice(0, -root.length) : path;
    url.pathname = prefix + '/' + opdsRoot.replace(/^\/+/, '');
    return url.href;
}
function qrPayload(url) {
    const parsed=new URL(url);
    if(!['http:','https:'].includes(parsed.protocol)||!usableHost(parsed.hostname)||parsed.username||parsed.password||parsed.search||parsed.hash)
        throw new Error('Некорректный адрес сервера');
    return `inpx-reader://connect?v=1&server=${encodeURIComponent(parsed.href)}`;
}
const downloadUrl='https://github.com/AceAsket/inpx-reader-releases/releases/latest';
module.exports={serverUrl,connectionUrls,opdsUrl,qrPayload,downloadUrl};
