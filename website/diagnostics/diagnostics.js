const $ = id => document.getElementById(id);
let chinese = false;
const t = (en, zh) => chinese ? zh : en;
const providers = [
    { id: "router", name: "OpenRouter", sub: ["Translation and speech recognition", "翻译与语音识别"], model: "deepseek/deepseek-v4.1-flash-1214", url: "https://openrouter.ai/api/v1/chat/completions" },
    { id: "eleven", name: "ElevenLabs", sub: ["Realtime speech recognition", "实时语音识别"], model: "scribe_v3_live" },
    { id: "cerebras", name: "Cerebras", sub: ["Streaming translation", "流式翻译"], model: "qwen-3.8-27b", url: "https://api.cerebras.ai/v1/chat/completions" }
];
const routerTests = {
    router: {model:"deepseek/deepseek-v4.1-flash-1214", title:"DeepSeek"},
    "router-cerebras": {model:"qwen/qwen3.8-27b", provider:"cerebras", title:"Cerebras · Qwen 3.8 27B"},
    "router-groq": {model:"meta-llama/llama-3.3-70b-instruct", provider:"groq", title:"Groq · Llama 3.3 70B"},
    "router-audio": {model:"qwen/qwen3-asr-1.7b", title:"Qwen3 ASR"}
};
const report = new Map();
let active;
const errorPreview = ["localhost", "127.0.0.1", "[::1]"].includes(location.hostname)
    && new URLSearchParams(location.search).get("demo") === "errors";
const ms = start => Math.round(performance.now() - start);
const safeCode = value => typeof value === "string" && /^[a-zA-Z0-9_-]{1,80}$/.test(value) ? value : typeof value === "number" ? String(value) : "";
function localized(node, en, zh) {
    node.dataset.en = en;
    node.dataset.zh = zh;
    node.textContent = t(en, zh);
    return node;
}
function el(tag, cls) {
    const node = document.createElement(tag);
    if (cls) node.className = cls;
    return node;
}
function button(en, zh, action, primary = false) {
    const node = localized(el("button", "btn small " + (primary ? "solid" : "line")), en, zh);
    node.onclick = action;
    return node;
}
function addField(card, id, en, zh, value, secret = false) {
    const label = localized(el("label"), en, zh);
    label.htmlFor = id;
    const input = el("input");
    input.id = id;
    input.type = secret ? "password" : "text";
    input.autocomplete = "off";
    input.spellcheck = false;
    input.value = value;
    card.append(label);
    if (!secret) {
        card.append(input);
        return;
    }

    input.dataset.credential = "";
    input.placeholder = "••••••••••••";
    const field = el("div", "credential-field");
    const toggle = el("button", "key-visibility");
    toggle.type = "button";
    toggle.setAttribute("aria-controls", id);
    toggle.innerHTML = '<svg viewBox="0 0 24 24" aria-hidden="true"><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12Z"/><circle cx="12" cy="12" r="3"/><path class="eye-slash" d="M3 3l18 18"/></svg>';
    function updateVisibility() {
        const revealed = input.type === "text";
        toggle.setAttribute("aria-pressed", String(revealed));
        toggle.setAttribute("aria-label", revealed ? t("Hide key", "隐藏密钥") : t("Show key", "显示密钥"));
        toggle.title = toggle.getAttribute("aria-label");
    }
    toggle.onclick = () => {
        input.type = input.type === "password" ? "text" : "password";
        updateVisibility();
    };
    toggle.addEventListener("update-language", updateVisibility);
    updateVisibility();
    field.append(input, toggle);
    card.append(field);
}
for (const p of providers) {
    const card = el("section", "diagnostic-card");
    const header = el("div", "card-head");
    const heading = el("h2");
    heading.textContent = p.name;
    const badge = localized(el("span", "badge"), "Ready", "就绪");
    badge.id = p.id + "-badge";
    header.append(heading, badge);
    card.append(header, localized(el("p", "sub"), ...p.sub));
    addField(card, p.id + "-key", "API key", "API 密钥", "", true);
    const actions = el("div", "card-actions");
    const tests = p.id === "router" ? [
        ["router", "DeepSeek", "DeepSeek"],
        ["router-cerebras", "Cerebras via OpenRouter", "通过 OpenRouter 测试 Cerebras"],
        ["router-groq", "Groq via OpenRouter", "通过 OpenRouter 测试 Groq"],
        ["router-audio", "Speech recognition", "语音识别"]
    ] : [[p.id, p.id === "eleven" ? "Realtime speech" : "Translation", p.id === "eleven" ? "实时语音" : "翻译"]];
    for (const [test, en, zh] of tests) {
        const control = el("div", "test-control");
        const model = el("div", "test-model");
        model.append(localized(el("strong"), en, zh));
        const code = el("code");
        code.textContent = routerTests[test]?.model ?? p.model;
        model.append(code);
        control.append(model, button("Test", "测试", () => run([test])));
        actions.append(control);
    }
    card.append(actions);
    const results = el("div", "results");
    results.id = p.id + "-results";
    results.setAttribute("aria-live", "polite");
    card.append(results);
    $("cards").append(card);
}
function render() {
    document.documentElement.lang = chinese ? "zh-CN" : "en";
    document.querySelectorAll("[data-en][data-zh]").forEach(node => node.textContent = t(node.dataset.en, node.dataset.zh));
    $("language").textContent = chinese ? "English" : "中文";
    document.querySelectorAll(".key-visibility").forEach(toggle => toggle.dispatchEvent(new Event("update-language")));
}
$("language").onclick = () => { chinese = !chinese; render(); };
function badge(id, state, en, zh) {
    const node = $(id + "-badge");
    node.dataset.state = state;
    localized(node, en, zh);
}
function stage(id, name, detail, output = "", failed = false) {
    for (const field of document.querySelectorAll("input[data-credential]")) {
        const secret = field.value.trim();
        if (secret) {
            detail = detail.split(secret).join("[redacted]");
            output = output.split(secret).join("[redacted]");
        }
    }
    const entry = { stage: name, detail, ...(output ? { output } : {}), ...(failed ? { failed: true } : {}) };
    report.get(id).stages.push(entry);
    const item = el("div", "result" + (failed ? " fail" : ""));
    const title = el("h3");
    title.textContent = name;
    const info = el("p");
    info.textContent = detail;
    item.append(title, info);
    if (output) {
        const out = el("output");
        out.textContent = output;
        item.append(out);
    }
    $(id + "-result-block").append(item);
}
class TestError extends Error {}
function errorDetails(error) {
    const fields = [
        ["Provider code / 服务错误码", error?.code ?? error?.status],
        ["Error type / 错误类型", error?.type],
        ["Limit source / 限制来源", error?.metadata?.limit_source],
        ["Reason / 原因", error?.metadata?.reason],
        ["Upstream provider / 上游服务", error?.metadata?.provider_name]
    ];
    return fields.map(([label,value]) => [label,safeCode(value)]).filter(([,value])=>value)
        .map(([label,value])=>label+" · "+value).join("\n");
}
const statusExplanation = {
    400:"Invalid request / 请求无效",
    401:"Authentication failed / 认证失败",
    402:"Payment or spending limit / 付款或额度限制",
    403:"Access forbidden / 访问被拒绝",
    404:"Endpoint or model unavailable / 接口或模型不可用",
    429:"Rate limit / 请求频率限制"
};
async function checkedFetch(url, init, signal, id, name) {
    const start = performance.now();
    let response;
    try {
        response = await fetch(url, { ...init, signal, redirect: "error" });
    } catch {
        if (signal.aborted) throw new TestError(signal.reason === "cancel" ? "Cancelled / 已取消" : "Timed out / 请求超时");
        throw new TestError("Browser network error (CORS, DNS, TLS or access restriction) / 浏览器网络错误，原因未确定");
    }
    if (!response.ok) {
        const data = await response.json().catch(() => ({}));
        const error = data.error || data.detail || {};
        const details = errorDetails(error);
        const retry = response.headers.get("retry-after");
        throw new TestError(["HTTP " + response.status + " · " + ms(start) + " ms",
            statusExplanation[response.status], details || "Provider code unavailable / 无可读取的服务错误码",
            retry && safeCode(retry) ? "Retry after / 重试等待 · " + retry + " s" : ""].filter(Boolean).join("\n"));
    }
    stage(id, name, "HTTP " + response.status + " · " + ms(start) + " ms");
    return response;
}
async function translate(p, key, model, signal, test, route) {
    const start = performance.now();
    const response = await checkedFetch(p.url, {
        method: "POST", headers: { Authorization: "Bearer " + key, "Content-Type": "application/json" },
        body: JSON.stringify({ model, messages: [{role:"system",content:"Translate the following Mandarin into natural English. Output only the translation."},{role:"user",content:"你好，我们明天晚上一起去看电影吧。"}], temperature:0, ...(route === "groq" ? {} : {reasoning_effort:"none"}), ...(route ? {provider:{only:[route],allow_fallbacks:false}} : {}), max_completion_tokens:128, stream:true })
    }, signal, test, "HTTP / 请求");
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "", output = "", first, reasoning, cost, actualModel, actualProvider;
    function consume(line) {
        if (!line.startsWith("data:")) return;
        const payload = line.slice(5).trim();
        if (!payload || payload === "[DONE]") return;
        const data = JSON.parse(payload);
        if (data.error) throw new TestError("Stream error / 流式请求错误\n" + (errorDetails(data.error) || "Provider code unavailable / 无可读取的服务错误码"));
        if (typeof data.provider === "string" && /^[\w .:/-]{1,100}$/.test(data.provider)) actualProvider = data.provider;
        const content = data.choices?.[0]?.delta?.content || "";
        if (content.trim() && first === undefined) first = ms(start);
        output += content;
        reasoning = data.usage?.completion_tokens_details?.reasoning_tokens ?? reasoning;
        cost = data.usage?.cost ?? cost;
        if (typeof data.model === "string" && /^[\w./:-]{1,160}$/.test(data.model)) actualModel = data.model;
    }
    try {
        while (true) {
            const {value, done} = await reader.read();
            if (done) break;
            buffer += decoder.decode(value, {stream:true});
            const lines = buffer.split("\n");
            buffer = lines.pop();
            for (const line of lines) consume(line);
        }
        buffer += decoder.decode();
        if (buffer.trim()) consume(buffer);
    } finally { await reader.cancel().catch(() => {}); }
    if (!output.trim()) throw new TestError("No translated text / 未收到翻译");
    stage(test, "Translation / 翻译", "First text / 首字 " + first + " ms · Total / 总耗时 " + ms(start) + " ms" + (actualModel ? "\n" + actualModel : "") + (actualProvider ? "\nProvider / 服务商 · " + actualProvider : "") + (reasoning !== undefined ? "\nReasoning tokens / 推理 token " + reasoning : "") + (typeof cost === "number" ? "\nUSD " + cost : ""), output);
}
async function audio(signal) {
    const response = await fetch("sample-audio.bin", {signal});
    if (!response.ok) throw new TestError("Test audio unavailable / 测试音频不可用");
    return new Uint8Array(await response.arrayBuffer());
}
function base64(bytes) {
    let value = "";
    for (let i = 0; i < bytes.length; i += 8192) value += String.fromCharCode(...bytes.subarray(i, i + 8192));
    return btoa(value);
}
function pcm(wav) {
    const view = new DataView(wav.buffer, wav.byteOffset, wav.byteLength);
    for (let i = 12; i + 8 <= wav.length;) {
        const len = view.getUint32(i + 4, true);
        if (String.fromCharCode(...wav.subarray(i, i+4)) === "data") return wav.subarray(i+8, i+8+len);
        i += 8 + len + (len % 2);
    }
    throw new TestError("Invalid fixture / 无效音频");
}
async function speechRouter(key, signal) {
    const bytes = await audio(signal);
    const start = performance.now();
    const response = await checkedFetch("https://openrouter.ai/api/v1/audio/transcriptions", {
        method:"POST", headers:{Authorization:"Bearer "+key,"Content-Type":"application/json"},
        body:JSON.stringify({model:"qwen/qwen3-asr-1.7b",language:"zh",input_audio:{format:"wav",data:base64(bytes)}})
    },signal,"router-audio","Speech HTTP / 语音请求");
    const result = await response.json();
    if (!result.text?.trim()) throw new TestError("No transcript / 未收到转录");
    stage("router-audio","Transcript / 转录","qwen/qwen3-asr-1.7b · "+ms(start)+" ms",result.text);
}
async function eleven(key, model, signal) {
    const samples = pcm(await audio(signal));
    const response = await checkedFetch("https://api.elevenlabs.io/v1/single-use-token/realtime_scribe?max_session_duration_seconds=30", {method:"POST",headers:{"xi-api-key":key}},signal,"eleven","Token / 令牌");
    const token = (await response.json()).token;
    if (!token) throw new TestError("No single-use token / 未收到令牌");
    if (signal.aborted) throw new TestError("Cancelled / 已取消");
    const query = new URLSearchParams({model_id:model,token,audio_format:"pcm_16000",language_code:"zh",commit_strategy:"manual"});
    await new Promise((resolve,reject) => {
        const start = performance.now();
        const ws = new WebSocket("wss://api.elevenlabs.io/v1/speech-to-text/realtime?"+query);
        let timer, done = false, sent = false, speechStart, first;
        function finish(error) {
            if (done) return;
            done = true;
            clearInterval(timer);
            signal.removeEventListener("abort", abort);
            ws.close();
            error ? reject(error) : resolve();
        }
        function abort() { finish(new TestError(signal.reason === "cancel" ? "Cancelled / 已取消" : "Timed out / 请求超时")); }
        signal.addEventListener("abort",abort,{once:true});
        ws.onopen = () => stage("eleven","WebSocket / 连接","Opened / 已连接 · "+ms(start)+" ms");
        ws.onerror = () => finish(new TestError("WebSocket error; HTTP status unavailable in browser / WebSocket 错误，浏览器无法读取 HTTP 状态码"));
        ws.onclose = event => finish(new TestError("WebSocket close code / 连接关闭码 · " + event.code + "\nClosed before transcript / 连接在转录完成前关闭"));
        ws.onmessage = event => {
            let data;
            try { data = JSON.parse(event.data); } catch { return; }
            if (data.message_type === "session_started" && !sent) {
                sent = true;
                stage("eleven","Session / 会话","Started / 已启动 · "+ms(start)+" ms");
                let offset = 0;
                speechStart = performance.now();
                timer = setInterval(() => {
                    if (ws.readyState !== WebSocket.OPEN) { finish(new TestError("Socket closed / 连接关闭")); return; }
                    const end = Math.min(offset + 3200,samples.length);
                    ws.send(JSON.stringify({message_type:"input_audio_chunk",sample_rate:16000,audio_base_64:base64(samples.subarray(offset,end)),commit:end === samples.length}));
                    offset = end;
                    if (end === samples.length) clearInterval(timer);
                },100);
            } else if (data.message_type === "partial_transcript" && data.text?.trim() && first === undefined) {
                first = ms(speechStart);
                stage("eleven","First partial / 首次部分转录",first+" ms",data.text);
            } else if (data.message_type === "committed_transcript" && data.text?.trim()) {
                stage("eleven","Final transcript / 最终转录",ms(speechStart)+" ms from audio start / 从音频开始",data.text);
                finish();
            } else if (/error|exceeded|unauth|quota|invalid|rate_limit|denied/i.test(data.message_type || "")) {
                finish(new TestError("Provider event / 服务事件 · "+(safeCode(data.message_type)||"error")+(errorDetails(data)?"\n"+errorDetails(data):"")));
            }
        };
    });
}
function prepareResult(test,id,p,model,route) {
    report.set(test,{provider:p.name,model,route:route?.provider||"default",stages:[]});
    $(test+"-result-block")?.remove();
    const block = el("section", "test-result");
    block.id = test+"-result-block";
    const title = el("h3", "test-title");
    title.textContent = route?.title ?? p.name;
    block.append(title);
    $(id+"-results").append(block);
}
function showErrorPreview(ids) {
    const samples = {
        router: "HTTP 401 · 324 ms\nAuthentication failed / 认证失败\nProvider code / 服务错误码 · 401",
        "router-cerebras": "HTTP 403 · 482 ms\nAccess forbidden / 访问被拒绝\nProvider code / 服务错误码 · 403\nUpstream provider / 上游服务 · Cerebras",
        "router-groq": "HTTP 429 · 167 ms\nRate limit / 请求频率限制\nProvider code / 服务错误码 · 429\nRetry after / 重试等待 · 30 s",
        "router-audio": "HTTP 402 · 520 ms\nPayment or spending limit / 付款或额度限制\nProvider code / 服务错误码 · 402\nLimit source / 限制来源 · openrouter_in_flight_budget\nReason / 原因 · in_flight_budget_exhausted\nRetry after / 重试等待 · 120 s",
        eleven: "HTTP 403 · 285 ms\nAccess forbidden / 访问被拒绝\nProvider code / 服务错误码 · access_denied",
        cerebras: "Browser network error (CORS, DNS, TLS or access restriction) / 浏览器网络错误，原因未确定"
    };
    localized($("notice"), "Simulated errors · no API requests", "模拟错误 · 无 API 请求");
    for (const test of ids) {
        const id = test.startsWith("router") ? "router" : test;
        const p = providers.find(value => value.id === id);
        const route = routerTests[test];
        prepareResult(test,id,p,route?.model ?? p.model,route);
        stage(test,"Result / 结果",samples[test],"",true);
        badge(id,"fail","Check results","查看结果");
    }
}
async function run(ids) {
    if (errorPreview) { showErrorPreview(ids); return; }
    if (active) return;
    const controller = new AbortController();
    active = controller;
    $("notice").textContent = "";
    document.querySelectorAll("button,input").forEach(node => node.disabled = node.id !== "cancel" && node.id !== "language");
    try {
        for (const test of ids) {
            if (controller.signal.aborted) break;
            const id = test.startsWith("router") ? "router" : test;
            const p = providers.find(value => value.id === id);
            const key = $(id+"-key").value.trim();
            const route = routerTests[test];
            const model = route?.model ?? p.model;
            prepareResult(test,id,p,model,route);
            badge(id,"running","Testing","测试中");
            const timeout = new AbortController();
            const cancel = () => timeout.abort("cancel");
            controller.signal.addEventListener("abort",cancel,{once:true});
            const deadline = setTimeout(() => timeout.abort("timeout"),30000);
            try {
                if (!key) throw new TestError("Enter a key first / 请先输入密钥");
                if (test === "router-audio") await speechRouter(key,timeout.signal);
                else if (id === "eleven") await eleven(key,model,timeout.signal);
                else await translate(p,key,model,timeout.signal,test,route?.provider);
                const failed = [...report].some(([name,result]) => (id === "router" ? name.startsWith("router") : name === id) && result.stages.some(s=>s.failed));
                badge(id,failed?"fail":"pass",failed?"Check results":"Passed",failed?"查看结果":"通过");
            } catch (error) {
                const message = timeout.signal.aborted ? (controller.signal.aborted?"Cancelled / 已取消":"Timed out / 请求超时") : error instanceof TestError ? error.message : "Unexpected response or network error / 响应或网络异常";
                stage(test,"Result / 结果",message,"",true);
                badge(id,"fail","Check results","查看结果");
            } finally {
                clearTimeout(deadline);
                controller.signal.removeEventListener("abort",cancel);
            }
        }
    } finally {
        active = undefined;
        document.querySelectorAll("button,input").forEach(node=>node.disabled=node.id==="cancel");
    }
}
$("all").onclick = () => run(["router","router-cerebras","router-groq","router-audio","eleven","cerebras"]);
$("cancel").onclick = () => active?.abort("cancel");
$("copy").onclick = async () => {
    const result = JSON.stringify({timestamp:new Date().toISOString(),origin:errorPreview?"localhost-simulated":"browser-direct",results:[...report.values()]},null,2);
    // Defense in depth even if a provider unexpectedly echoes an entered key.
    const redacted = [...document.querySelectorAll("input[data-credential]")].reduce((text,input)=>input.value.trim()?text.split(input.value.trim()).join("[redacted]"):text,result);
    try { await navigator.clipboard.writeText(redacted); $("notice").textContent=t("Copied","已复制"); }
    catch { $("notice").textContent=t("Clipboard unavailable","无法访问剪贴板"); }
};
window.addEventListener("pagehide",()=>{active?.abort("cancel");document.querySelectorAll("input[data-credential]").forEach(input=>input.value="");});

if (errorPreview) showErrorPreview(["router","router-cerebras","router-groq","router-audio","eleven","cerebras"]);
