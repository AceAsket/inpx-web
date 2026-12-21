const fs = require('fs-extra');
const path = require('path');
const yazl = require('yazl');

const MarkdownIt = require('markdown-it');
const {repository, version} = require('../package.json');
const {fileName: authStateFile} = require('../server/core/RustAuthState');
const {executableNames, rustProgramEntry, isWindows, experimentalTargets} = require('./release-archive');

const args = process.argv.slice(2);
const native = args.includes('--rust');
const platform = args.find(value => value !== '--rust');

const distDir = require('./dist-dir');
const tmpDir = `${distDir}/tmp`;
const publicDir = `${tmpDir}/public`;
const outDir = `${distDir}/${platform}`;

async function zipDirectoryToFile(sourceDir, targetFile) {
    const zipFile = new yazl.ZipFile();
    const entries = await fs.readdir(sourceDir, {withFileTypes: true});

    async function addDir(baseDir, relativeDir = '') {
        const dirPath = (relativeDir ? path.join(baseDir, relativeDir) : baseDir);
        const dirEntries = await fs.readdir(dirPath, {withFileTypes: true});

        for (const entry of dirEntries) {
            const entryRelativePath = (relativeDir ? path.join(relativeDir, entry.name) : entry.name);
            const entryFullPath = path.join(baseDir, entryRelativePath);

            if (entry.isDirectory()) {
                await addDir(baseDir, entryRelativePath);
            } else if (entry.isFile()) {
                zipFile.addFile(entryFullPath, entryRelativePath.replace(/\\/g, '/'));
            }
        }
    }

    if (entries.length)
        await addDir(sourceDir);

    await fs.ensureDir(path.dirname(targetFile));
    await new Promise((resolve, reject) => {
        zipFile.outputStream
            .pipe(fs.createWriteStream(targetFile))
            .on('close', resolve)
            .on('error', reject);
        zipFile.end();
    });
}

async function bundleJxlDecoder() {
    const binDir = path.join(outDir, 'bin');
    await fs.ensureDir(binDir);
    const targets = {
        win: 'win32-x64-msvc',
        linux: 'linux-x64-gnu',
        'linux-arm64': 'linux-arm64-gnu',
        macos: 'darwin-x64',
    };
    const target = targets[platform];
    if (!target) return;

    let binding;
    try {
        binding = require.resolve(`@napi-rs/image-${target}`);
    } catch (error) {
        if (error.code !== 'MODULE_NOT_FOUND') throw error;
        console.warn(`Optional JXL addon for ${target} is unavailable, using djxl`);
        return;
    }
    await fs.copy(binding, path.join(binDir, 'inpx-jxl.node'));
    await fs.copy(path.join(path.dirname(require.resolve('@napi-rs/image')), 'LICENSE'),
        path.join(binDir, 'LICENSE.inpx-jxl'));
}

async function build() {
    if (!platform || args.filter(value => value !== '--rust').length !== 1)
        throw new Error('Usage: node build/prepkg.js <target> [--rust]');
    const [application] = executableNames(platform, false);
    if (experimentalTargets.includes(platform) && !native)
        throw new Error('The experimental x86 package requires --rust');

    const rustTarget = process.env.CARGO_TARGET_DIR || path.resolve(__dirname,'../rust/target');
    const authState = process.env.INPX_RUST_AUTH_WASM || path.join(rustTarget,'wasm32-unknown-unknown/release',authStateFile);
    const authBytes = native ? null : await fs.readFile(authState);
    if (authBytes && !WebAssembly.validate(authBytes))
        throw new Error(`Invalid Rust authentication module: ${authState}`);
    const nativePlatform = {win:'win32:x64',linux:'linux:x64','linux-arm64':'linux:arm64',macos:'darwin:x64'};
    const programs = [];
    for (const program of native ? ['server'] : ['server','catalog','reader']) {
        const entry = rustProgramEntry(platform,program);
        let source = process.env[`INPX_RUST_${program.toUpperCase()}_BINARY`];
        if (!source && nativePlatform[platform] === `${process.platform}:${process.arch}`) {
            const local = path.join(rustTarget,'release',path.basename(entry));
            if (await fs.pathExists(local)) source = local;
        }
        if (source) {
            await fs.access(source);
            programs.push({source,entry:native ? application : entry});
        } else if (native) {
            throw new Error(`Missing Rust ${program} for ${platform}. Build it or set INPX_RUST_${program.toUpperCase()}_BINARY.`);
        }
    }

    if (!native) require('./patch-pkg')();
    await fs.access(path.join(publicDir,'index.html'));

    await fs.emptyDir(outDir);
    await fs.ensureDir(path.join(outDir,'bin'));
    if (native && isWindows(platform)) {
        const launcher = await fs.readFile(path.join(__dirname, 'start-portable.cmd'), 'utf8');
        await fs.writeFile(path.join(outDir, 'start-portable.cmd'), launcher.replace(/\r?\n/g, '\r\n'));
    }
    if (authBytes) {
        await bundleJxlDecoder();
        await fs.writeFile(path.join(outDir,'bin',authStateFile),authBytes);
    }
    for (const {source,entry} of programs) {
        const output = path.join(outDir,entry);
        await fs.copyFile(source,output);
        if (!isWindows(platform)) await fs.chmod(output,0o755);
    }
    if (programs.length) {
        await fs.copyFile(path.resolve(__dirname, '../rust/catalog/LICENSE.quickjs'),
            path.join(outDir,'bin','LICENSE.quickjs'));
    }

    // Добавляем README в релиз.
    const readme = await fs.readFile(path.resolve(__dirname, '../README.md'), 'utf-8');
    const converter = new MarkdownIt({html: true, linkify: true});
    // Match the GitHub anchors used by the README's plain-text headings.
    converter.renderer.rules.heading_open = (tokens, i, options, env, renderer) => {
        const id = tokens[i + 1].content.toLowerCase().replace(/[^\p{L}\p{N}_ -]/gu, '').replace(/ /g, '-');
        tokens[i].attrSet('id', id);
        return renderer.renderToken(tokens, i, options);
    };
    // The release ZIP contains readme.html, but not the documentation tree.
    converter.renderer.rules.link_open = (tokens, i, options, env, renderer) => {
        const href = tokens[i].attrGet('href');
        if (href.startsWith('./')) tokens[i].attrSet('href', `https://github.com/${repository}/blob/v${version}/${href.slice(2)}`);
        return renderer.renderToken(tokens, i, options);
    };
    const rendered = converter.render(readme);
    const document = `<!doctype html>
<html lang="ru"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>INPX Web</title>
<style>
body { max-width: 64rem; margin: auto; padding: 1rem; font: 1rem/1.55 system-ui, sans-serif; overflow-wrap: anywhere; }
img { max-width: 100%; height: auto; }
table, pre { display: block; overflow-x: auto; }
th, td { padding: .3rem .6rem; text-align: left; }
#оглавление + ul { list-style: none; padding: 0; }
#оглавление + ul li { margin-block: .6rem; }
#оглавление + ul a { display: inline-block; max-width: 100%; }
</style>
</head><body>${rendered}</body></html>\n`;
    await fs.writeFile(`${outDir}/readme.html`, document);

    const zipFile = `${tmpDir}/public.zip`;
    const jsonFile = native ? path.join(outDir,'bin','public.json') : path.join(distDir,'public.json');
    await fs.remove(zipFile);
    await zipDirectoryToFile(publicDir, zipFile);
    const data = (await fs.readFile(zipFile)).toString('base64');
    await fs.writeFile(jsonFile, JSON.stringify({data}));
}

async function main() {
    try {
        await build();
    } catch(e) {
        console.error(e);
        process.exit(1);
    }
}

main();
