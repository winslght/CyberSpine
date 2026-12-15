# 本地小模型运行时选型评估

> 本机小模型是后续目标。现阶段先用可选的 DeepSeek 云端判断验证真实业务闭环，见[开发路线](roadmap.md)。

基线 `develop@e0031e3`。资料核对于 2026-12-13 UTC。建议用已有的
`llama-server` CPU 可执行包和 loopback 适配器做一次短时 Windows 实测。
日常继续由规则判定。只有规则留下会改变决策的残差时，才值得考虑调用小模型。
本轮交付文档，未下载权重、编译候选运行时或运行 Windows、CPU 推理及 GPU 实验。

## 现有证据和比较口径

- 任务提供的历史结果是 Qwen2.5 0.5B 直接做唤醒判断答对 14/26（53.8%）。
  平衡样本的随机猜测期望为 13/26。这个结果只高一个样本，无法支撑让模型承担主判断。
  基线仓库有语料及实验说明，未找到这次 14/26 的原始报告，运行条件、错误分布和复现均未核实。
  [平衡语料的原始实验说明](local-mind-replay.md#rule-first-scoring-schema-version-3)
- 当前回放规则覆盖全部 26 个 tick，语料预期 13 次唤醒。本轮在 Linux
  用现有 `--qwen-benchmark --llama` 入口验证了 26/26 标签匹配、零残差、零推理请求
  和预算通过。
  另有粗粒度唤醒门，只有未知、过期或冲突的类别足以改变结果时才产生残差。
  该门的 `ResidueProvider` 与回放适配器的 `Provider` 是两个接口，当前
  `llama::Llama` 只实现后者。用粗粒度残差做真实影子评估需要另立任务。
  [规则优先回放](local-mind-replay.md#rule-first-scoring-schema-version-3) ·
  [粗粒度残差](../crates/cyberspine-cognition/src/wake_gate/residue.rs) ·
  [本地模型接口](../crates/cyberspine-localmodel/src/lib.rs)
- 对照固定为本机已有的 Qwen2.5-0.5B-Instruct Q4_K_M GGUF（官方文件 491 MB，
  Apache-2.0），一条短合成分类提示、单并发、最多两个输出 token、2K 上下文、
  两条 CPU 推理线程。记录本机文件 SHA-256 并与官方文件元数据对照。按官方架构，
  F16 K/V 的缓存张量估算为 `2048 × 24 层 × 2（K/V）× 2 头 × 64 × 2 字节`
  = 24 MiB。实际分配、权重驻留、工作缓冲区和进程开销未实测。491 MB 是磁盘权重大小。
  [官方模型卡](https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF) ·
  [权重文件元数据](https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct-GGUF/blob/main/qwen2.5-0.5b-instruct-q4_k_m.gguf) ·
  [架构配置](https://huggingface.co/Qwen/Qwen2.5-0.5B-Instruct/blob/main/config.json)
- 延迟按启动至就绪、就绪后首个回复、后续回复分别计时。热请求成本由排队、分词、
  提示预填充、最多两步生成和传输组成。仅供估算的未验证情景：16–64 输入 token，
  假设预填充 100–500 token/s、解码 10–50 token/s，则两部分合计约 50–840 ms，
  另计排队、分词和传输。这些速率是敏感性分析的输入，所有候选在晋宇 PC 上的
  真实速率、首请求开销和冷启动均未知。零残差时，推理调用频率为零。预加载会
  产生空闲内存成本，每次按需启动则会把加载时间计入事件的总延迟。

## 路线比较

### 1. llama-server sidecar

- **许可证与维护。** llama.cpp 为 MIT。仓库已有的协议参考固定在
  `b8075`（`cceb1b4`），官方 release 提供 Windows x64 CPU 包。上游近期的
  `v1.1.1` 发布记录同时列有推理和服务器 API 变动，说明项目在维护，也提供了
  重新验证升级的具体原因。首次实验沿用 `b8075`，将 tag、版本输出和实际文件哈希一起记录。
  [许可证](https://github.com/ggml-org/llama.cpp/blob/master/LICENSE) ·
  [b8075](https://github.com/ggml-org/llama.cpp/releases/tag/b8075) ·
  [v1.1.1](https://github.com/ggml-org/llama.cpp/releases/tag/v1.1.1)
- **构建与体积。** 使用已解包的 CPU 版本无需编译 C++。若日后从源码构建，
  Windows 路线是 VS 2022 C++ / Windows SDK 加 CMake，限定 Release 的
  `llama-server` 目标及 `cmake --build ... --parallel 2`。
  本次核实了 b8075 的官方 CPU 包链接，精确压缩包、`llama-server.exe`
  和必要 DLL 字节数未核实。作为独立量级参考，另一上游 CI 构建
  `70adb1b` 列出 CPU x64 全套压缩包 17.2 MB。横向比较时记录 EXE 与所需 DLL 的解包字节数之和。
  目标 PC 的运行库前置条件与源码构建时间未验证。
  [构建指南](https://github.com/ggml-org/llama.cpp/blob/master/docs/build.md) ·
  [上游 CI 体积参考](https://github.com/ggml-org/llama.cpp/actions/runs/32604532002/attempts/1)
- **延迟与内存（未验证）。** 短热请求可先用上述算式规划，另计一次 loopback 往返、
  HTTP 编码及 server 排队。和相同引擎的进程内路线相比，省去这些开销能节约多少未知。
  sidecar 自己持有权重页、KV 和工作缓冲区，可以随子进程退出回收运行时内存。
  Windows 文件缓存可能保留模型页，需分别测 working set 和 private bytes。
- **API 和隔离。** 复用 `cyberspine-localmodel::llama::Llama` 的
  `127.0.0.1:8080` 原生 `POST /completion`。请求用零温、seed 42、非流式、
  `Q/E` grammar 和 2 token 上限。客户端对 HTTP 状态、定长封包、连接关闭、
  8 KiB 总上限、五个字段及精确一字节结果有严格要求。升级前重验原始响应，
  b8075 文档把 `stop` 描述为流式状态，现有非流式请求的响应仍必须带
  `stop=true`。文档还说明字段缺失时会直接省略。该字段在实际非流式回复中的
  存在性、token 计数和截断仍需真机验证。后端崩溃的进程范围是 sidecar。
  调用方等候有期限，服务端计算是否因断连而取消未验证。回环只限制网络范围，
  本机端口归属及进程身份仍需核对。首测只发送合成类别。
  [b8075 协议](https://github.com/ggml-org/llama.cpp/blob/b8075/tools/server/README.md) ·
  [适配器实现](../crates/cyberspine-localmodel/src/llama.rs)

### 2. llama-cpp-2 进程内绑定

- **许可证与维护。** 绑定及 sys crate 为 MIT 或 Apache-2.0，内含 MIT 的
  llama.cpp。核查 `0.1.161`（发布记录 2026-11-03），相邻版本有上游更新和 Rust
  接口调整。若进入试验，将 wrapper、sys 解析版本、bundled llama.cpp 提交及
  CPU feature 一并记录，保留 Cargo.lock。以实测支持的绑定 API 为准。
  [绑定发布历史](https://github.com/utilityai/llama-cpp-rs/releases/tag/0.1.161) ·
  [绑定清单](https://docs.rs/crate/llama-cpp-2/latest/source/Cargo.toml.orig) ·
  [sys 版本清单](https://docs.rs/crate/llama-cpp-sys-2/0.1.161/source/Cargo.toml.orig)
- **构建与体积。** Rust MSVC 目标还需 MSVC C++、Windows SDK、CMake 和
  bindgen 所需的 LLVM/libclang，CPU-only 时显式检查已选 feature。
  构建会把原生引擎带入 Rust 发布流程。Windows 冷构建时间、链接后 EXE
  增量及可能随发行带的 DLL 大小未验证。应以同 profile、同工具链的
  release 产物做开关前后差值，计入 DLL，单独记录构建峰值资源。
  [sys 构建脚本](https://docs.rs/crate/llama-cpp-sys-2/0.1.161/source/build.rs) ·
  [绑定 feature](https://docs.rs/crate/llama-cpp-2/0.1.161/features)
- **延迟与内存（未验证）。** 同一 llama.cpp 修订、同模型、同线程数与参数时，
  预期与 sidecar 的引擎耗时同量级。仍需分词、预填充、生成及按需加载，省去 HTTP
  的收益须单测。权重、KV、缓冲区及其峰值计入宿主。比较时扣除宿主空载基线，
  验证释放上下文后的占用，不能从加载 API 推断实际回收量。
- **API 和隔离。** 可在 `cyberspine-localmodel` 实现同一 `Provider`，复用
  提示、`Q/E` 解码、token 计数及 deadline 语义。绑定负责调用原生引擎，
  适配器仍要设置 grammar sampler、上下文、解码步数和错误转换。
  若载入 resident，原生崩溃或 abort 会影响整个 resident 的感知、策略和审计。
  Rust worker 超时只能结束等待，线程内原生中止与内存回收均未验证。
  [绑定文档](https://docs.rs/llama-cpp-2/0.1.161/llama_cpp_2/)

### 3. Rust 运行时备选

| 维度 | mistral.rs | Candle |
| --- | --- | --- |
| 许可证、维护 | MIT。核对 `v0.9.5`，官方 Windows CPU 发布包时间为 2026-10-19。发布记录包含运行时及模型支持修改。 [许可证](https://github.com/EricLBuehler/mistral.rs/blob/v0.9.5/LICENSE) · [发布记录](https://github.com/EricLBuehler/mistral.rs/releases/tag/v0.9.5) | MIT 或 Apache-2.0。`candle-core 0.11.1` 发布于 2026-10-31。上游仓库仍有发布和量化 Qwen2 示例。 [许可证](https://github.com/huggingface/candle) · [crate 发布历史](https://docs.rs/crate/candle-core/0.11.1) |
| Windows 构建与体积 | 官方 `v0.9.5` x64 MSVC CPU ZIP 标示 32.6 MB；解包 EXE、DLL 体积未核实。预编译包避开本地编译。CPU 源码指南要求 VS 2022 Build Tools 和 Cargo，未列 CMake 为 CPU CLI 前置。干净 Windows 构建、传递依赖和耗时待实测。 [CPU 包](https://github.com/EricLBuehler/mistral.rs/releases/expanded_assets/v0.9.5) · [构建指南](https://docs.mistralrs.dev/developer/from-source/) | CPU 路径可从 MSVC Rust、Cargo 和关闭可选加速特性起步，核心依赖表没有 llama.cpp CMake 构建。选定整套依赖的 Windows 构建和 CMake 要求仍未核验。未找到与本用例相配的 Windows 发布二进制，EXE 与 DLL 字节数未知。按 Release 单用途 runner 或宿主增量实测，crate 源码体积无法代替。 [CPU 依赖元数据](https://docs.rs/crate/candle-core/0.11.1) |
| 0.5B Q4 延迟与内存 | 文档列出 Qwen2.5 GGUF 支持及本地路径。指定文件加载、CPU 短请求延迟与调度、KV 分配成本均未验证。先用共同的 50–840 ms 计算情景和 2 s 截止规划实测。窗口内能否完成未知。 [GGUF 支持](https://docs.mistralrs.dev/reference/gguf-support/) · [本地加载](https://docs.mistralrs.dev/guides/models/run-gguf/) | 上游量化 Qwen2 示例有 0.5B 选项、CPU 设备和本地 GGUF 参数。指定文件和 tokenizer 兼容性、CPU 预填充与解码耗时、张量和缓存实际占用均未验证。同样用 50–840 ms 计算情景规划，能否达到 2 s 截止未知。 [量化 Qwen2 示例](https://github.com/huggingface/candle/blob/main/candle-examples/examples/quantized-qwen2-instruct/main.rs) |
| 适配与版本 | 优先评估隔离的原生服务，版本和包哈希固定 `v0.9.5`。在 `Provider` 内另做协议映射和严格校验，保留分类提示、结构化输出、token 计数和 deadline。已查到约束输出文档，当前 llama 原生线协议兼容性未验证。库方式则固定 Rust API 和 Cargo.lock。 [SDK 接口](https://github.com/EricLBuehler/mistral.rs/blob/v0.9.5/mistralrs/README.md) · [约束输出](https://docs.mistralrs.dev/guides/serve/structured-output/) | 固定 core、transformers 为核查的 0.11.1 并固定 tokenizer 版本或提交，基于现有量化示例实现 `Provider`。需负责本地 tokenizer、短上下文、受限采样、停止和计数，复用 `Q/E` 解码。示例的限制与项目协议的等价性未验证。独立 runner 还需要薄进程协议。 [Transformers 版本](https://docs.rs/crate/candle-transformers/0.11.1) · [推理示例](https://github.com/huggingface/candle/blob/main/candle-examples/examples/quantized-qwen2-instruct/main.rs) |
| 崩溃范围 | 独立进程可隔离崩溃，进程内库的致命错误影响宿主。Windows 断连和退出回收未验证。 | 进程内 panic 若越过 worker、abort 或致命错误可影响宿主，独立 runner 可隔离崩溃。Windows 取消和退出回收未验证。 |

## 晋宇 PC 的最小验证

先用 b8075 CPU sidecar。复用已有的交付包、原生接口和回放工具，先取得一条真实
模型回复及进程成本。RTX 4060 噪声是停止条件，本步骤只跑 CPU。仅当 CPU
实测达不到预算且残差收益已成立，才另行评估 iGPU，测共享内存、驱动和噪声。

1. 用已打开的 PowerShell 与本机已备齐并可信的 b8075 CPU-only EXE/DLL、GGUF。
   缺任一工件就记录缺项并结束。记录 Git revision、CPU/RAM、运行时版本、
   EXE/DLL/GGUF 的哈希和字节数。使用离线环境，确认 8080 空闲。
   有缓存时先运行一次现有回放。构建只用 `-j2`，复用已有 target 目录，
   给这一阶段最多两分钟，超限取消本次构建。预期 26 个规则决策，零 residue、
   零 attempts、零 generated tokens。

   ```powershell
   cargo run --offline --locked -j2 -q -p cyberspine-localmodel --example score --features llama-http -- --qwen-benchmark --llama
   ```

2. 在同一已打开的会话里用 `Start-Process -NoNewWindow -PassThru` 启动下列
   命令，stdout/stderr 重定向到新建临时目录，保存子进程对象，并在
   `finally` 停止和等待该进程退出。模型和 EXE 路径使用绝对路径。
   不开新窗口、浏览器、服务或自启动项。记录启动至 `GET /health` 返回
   200 的时间，最多等 15 秒。核对监听仅在 `127.0.0.1:8080`，端口 PID 为刚启动
   的进程，日志中无 GPU 后端执行。确认缓存开关和设备选项被该本地二进制接受。

   ```text
   llama-server.exe -m "<已存在的本地 GGUF>" --host 127.0.0.1 --port 8080 --device none -ngl 0 --no-op-offload -c 2048 -t 2 -tb 2 -np 1 --poll 0 --poll-batch 0 --no-webui --no-cache-prompt
   ```

3. 在当前会话直接用 Windows `curl.exe` 测真实协议。把下面的 JSON 存为
   临时目录中的无 BOM UTF-8 文件 `request.json`，从该目录运行 curl。先做一个就绪后首请求，再做五个串行热请求，
   每次间隔约一秒，每次最多 2 秒。检查 HTTP 200、关闭连接、定长且总响应
   不超过 8192 字节、恰好五个字段、`stop=true`、`truncated=false`、
   正整数输入 token 及 1–2 个输出 token。正文的 `content` 必须为精确的
   `Q` 或 `E`。任一失败即记录并停止。这个直连探针测真实推理与线协议，
   回放测规则是否跳过模型。实际适配器发起推理的端到端测试仍待独立的实残差或直调用例。

   ```json
   {"prompt":"Now \"high\"; prior \"low\". Wake top brain? Q=quiet, E=wake.\n","temperature":0,"seed":42,"n_predict":2,"stream":false,"response_fields":["content","stop","truncated","tokens_evaluated","tokens_predicted"],"grammar":"root ::= \"Q\" | \"E\""}
   ```

   ```powershell
   curl.exe --noproxy '*' --http1.1 --max-time 2 --silent --show-error --include --header 'Connection: close' --header 'Content-Type: application/json' --data-binary '@request.json' --write-out '\nseconds=%{time_total}\n' http://127.0.0.1:8080/completion
   ```

4. sidecar 总时长最多 60 秒。记录 5 秒空闲的 CPU 时间增量、空闲及试验峰值
   working set/private bytes、首请求与热请求原始耗时、CPU/GPU 执行状态、风扇感受和
   是否抢焦点。无传感器证据的字段记未知。结束清理本次生成的探针文件、原始日志与
   临时目录，仅保留非敏感汇总。确认子进程退出、8080 释放、无残留进程，
   追加一次 2 秒以内的失败探针确认服务已不可达。全部 Windows 操作及退出、焦点
   与风扇表现均待真机验证。

## 会改变推荐的证据

- **协议或稳定性。** 固定包在目标机加载失败，或响应字段、封包、token 数和
  截止时间不符，推翻该版本适配可用的假设。若是版本契约问题，可先用另一个
  固定 CPU 版本重测；若固定端口的进程归属和退出回收无法可靠管理，保持 rules-only，
  再比较有独立进程边界的成熟替代方案。
- **安静和资源。** 首个短样本试验的建议筛选线为热请求全部小于 1 s、每次
  2 s 内完成、sidecar 空闲约 0 CPU（5 s 内累计 CPU 时间增量不超过 0.05 s）、
  峰值 working set 不超过 1 GiB、无可察觉风扇抬升或焦点变化、结束无残留。
  这些是拟议阈值，五个热样本只用于筛查。若按需启动加第一次回复超过 2 s，
  推翻「每次事件冷启动」方案，即使热测合格。生产前需要测实际事件间隔下的驻留成本，
  追加重启轮次验证冷、热延迟分布。仅在成对测量证明 HTTP 路径的开销会导致超限、
  且同引擎进程内确实过线时，才重新权衡进程内绑定的宿主崩溃代价。Rust 备选也须
  在相同负载和资源口径下过线才值得更换。
- **残差价值。** 在独立标注的真实残差影子回放中，与规则安静回退比较。
  若真实残差很少、无法可靠标注，或模型没有增加正确唤醒、增加错误唤醒，
  保持规则处理。语法有效率和模型速度解决的是运行时问题，模型价值取决于
  实际残差上的正确与错误唤醒数。
