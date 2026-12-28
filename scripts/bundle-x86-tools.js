const {execFileSync} = require('node:child_process');
const fs = require('node:fs/promises');
const os = require('node:os');
const path = require('node:path');
const StreamZip = require('node-stream-zip');
const {isWindows,experimentalTargets} = require('../build/release-archive');
const dist = require('../build/dist-dir');
const {download, version:kindlingVersion} = require('./bundle-kindling');
const {bundleMutool} = require('./bundle-mutool');
const {bundleDdjvu} = require('./bundle-ddjvu');

const fbcVersion = 'v2.1.1';
const fbcAssets = {
    'linux-x86-sse2':['fbc-linux-386.zip','48a799dbd8e997b01401373016adfd567ad2214d1967e36fe907f132333c2c06'],
    'win-x86-sse2':['fbc-windows-386.zip','29cf87d5c13d758c9464d59b098de472b130f30a81539d350a0f33ea9b11064e'],
};

async function bundleFbc(target,bin,tmp) {
    const [name,sha] = fbcAssets[target];
    const file = isWindows(target) ? 'fbc.exe' : 'fbc';
    const archive = path.join(tmp,name);
    const repo = 'rupor-github/fb2cng';
    await download(`https://github.com/${repo}/releases/download/${fbcVersion}/${name}`,sha,archive);
    const zip = new StreamZip.async({file:archive});
    try {
        await zip.extract(file,path.join(bin,file));
    } finally { await zip.close(); }
    if (!isWindows(target)) await fs.chmod(path.join(bin,file),0o755);
    await download(`https://raw.githubusercontent.com/${repo}/${fbcVersion}/LICENSE`,
        '3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986',path.join(bin,'LICENSE.fb2cng'));
    await fs.writeFile(path.join(bin,'fb2cng-source.txt'),`fb2cng ${fbcVersion}\nhttps://github.com/${repo}/tree/${fbcVersion}\n${name} SHA256 ${sha}\n`);
}

async function bundleWindowsKindling(bin,tmp) {
    const archive = path.join(tmp,'kindling.tar.gz');
    await download(`https://codeload.github.com/ciscoriordan/kindling/tar.gz/refs/tags/${kindlingVersion}`,
        '6b85364aa51c041c2920fade89f2695a3037bda607bb71051df0ca5f25e9d0b3',archive);
    const cwd = path.join(tmp,'kindling');
    await fs.mkdir(cwd);
    execFileSync('tar',['-xzf',archive,'--strip-components=1'],{cwd,stdio:'inherit'});
    const triple = 'i686-pc-windows-msvc';
    execFileSync('cargo',['build','--locked','--release','--target',triple,'--bin','kindling-cli'],{
        cwd,stdio:'inherit',env:{...process.env,CARGO_TARGET_DIR:path.join(cwd,'target'),
            CARGO_TARGET_I686_PC_WINDOWS_MSVC_RUSTFLAGS:'-C target-feature=+crt-static'},
    });
    await fs.copyFile(path.join(cwd,'target',triple,'release','kindling-cli.exe'),path.join(bin,'kindling.exe'));
    await fs.copyFile(path.join(cwd,'LICENSE'),path.join(bin,'LICENSE.kindling'));
}

async function main(target) {
    if (!experimentalTargets.includes(target) || process.arch !== 'x64' ||
        process.platform !== (isWindows(target) ? 'win32' : 'linux'))
        throw Error('Run on the matching x64 host for win-x86-sse2 or linux-x86-sse2');
    const bin = path.join(dist,target,'bin');
    await fs.access(path.join(bin,'public.json'));
    const tmp = await fs.mkdtemp(path.join(os.tmpdir(),'inpx-x86-'));
    try {
        await bundleFbc(target,bin,tmp);
        if (isWindows(target)) {
            await bundleWindowsKindling(bin,tmp);
        } else {
            const tools = path.join(tmp,'tools');
            execFileSync('docker',['buildx','build','--target','converters-x86-tools','--output',`type=local,dest=${tools}`,'.'],
                {cwd:path.resolve(__dirname,'..'),stdio:'inherit'});
            await fs.cp(tools,bin,{recursive:true});
            for (const file of ['kindling','mutool']) await fs.chmod(path.join(bin,file),0o755);
        }
    } finally {
        await fs.rm(tmp,{recursive:true,force:true,maxRetries:5,retryDelay:250});
    }
    if (isWindows(target)) await bundleMutool(target,bin);
    await bundleDdjvu(target,bin);
}

module.exports = {bundleFbc};
if (require.main === module) main(process.argv[2]).catch(error=>{console.error(error);process.exitCode=1;});
