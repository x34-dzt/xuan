//! Translation-only benchmark: sends the same real lines to the configured provider,
//! one at a time, and reports time to first word, total time and tokens.
//!
//!     TRANSLATE_PROVIDER=cerebras cargo run --release --example bench_llm

use std::time::Instant;
use xuan::config::Config;
use xuan::translate::{Priority, Prompts, Router};

const ZH_LINES: &[&str] = &[
    "怎么拍我有点丑丑的？",
    "哈喽，大家好！今天是，你过来一点。今天是2026年的6月21日，然后是。",
    "我们最后一次一起逛操场，我们马上就要离开这个可恶的学校了。你有什么话想说？",
    "说不定不是最后一次了。你说咱们万一考到一起怎么办？",
    "应该没有这个风险，因为我觉得我的成绩比他好。",
    "说实话，我他妈的终于解脱了！",
    "三年了，每天早上6点起床，我真的受够了。",
    "没事啊，没考到也没关系，只要你想回来，你可以给我发信。",
    "哎呀，你过来一点，别那么肉麻。走吧，我们去吃最后一顿食堂的饭。",
    "还有就是我最喜欢台湾的一个地方就是他们的洗手间大部分都是免治马桶。",
    "这边有一个电视机，你可以看电视，然后一直在这边泡浴，多爽！",
    "你他妈的再说一遍试试，傻逼。",
];

const EN_LINES: &[&str] = &[
    "Hey, can you hear me okay? My mic was acting up earlier.",
    "Honestly, I'm so fucking tired today, work was a nightmare.",
    "No big deal, we can just do it tomorrow if you're busy.",
    "Wait, you're telling me you've never been to Shanghai? That's crazy.",
    "I'll send you the link after this call, just remind me.",
    "What the fuck, that's so unfair, they can't just do that.",
    "Break a leg on your exam tomorrow, you're gonna kill it.",
    "I'm down for dinner on Friday if you're free around seven.",
];

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    dotenvy::dotenv().ok();
    // Benchmarks the primary provider only: no fallback, so the numbers are its own.
    let mut config = Config::from_env()?;
    let cfg = config.translators.remove(0);
    println!("== {} · {}", cfg.provider, cfg.model);
    let llm = Router::new(vec![cfg], None, Prompts::for_pair(config.pair))?;
    llm.warm_up().await;

    let (mut firsts, mut totals, mut prompt, mut completion) = (Vec::new(), Vec::new(), 0, 0);
    let lines = match config.pair {
        xuan::config::LanguagePair::ZhEn => ZH_LINES,
        xuan::config::LanguagePair::EnZh => EN_LINES,
    };
    for line in lines {
        let started = Instant::now();
        let mut first = None;
        let mut en = String::new();
        let routed = llm
            .translate(&format!("Translate:\n{line}"), Priority::Final, |d| {
                first.get_or_insert_with(|| started.elapsed());
                en.push_str(d);
            })
            .await?;
        let (first, total) = (first.unwrap_or_default().as_millis(), started.elapsed().as_millis());
        firsts.push(first);
        totals.push(total);
        prompt += routed.usage.prompt_tokens;
        completion += routed.usage.completion_tokens;
        println!("{first:>5} ms {total:>5} ms  {}", en.trim());
    }
    firsts.sort_unstable();
    totals.sort_unstable();
    let mid = |v: &[u128]| v[v.len() / 2];
    println!(
        "-- first word p50 {} ms, max {} ms · total p50 {} ms · tokens {prompt} in / {completion} out",
        mid(&firsts),
        firsts[firsts.len() - 1],
        mid(&totals)
    );
    Ok(())
}
