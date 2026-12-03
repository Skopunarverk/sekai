# Sekai 代码质量与设计评估

**结论**　建议保留现有生成架构。生成内核对世界来源、水量账本和发布时机有明确约束。当前优先修正矿藏编辑后的显示和正式版发布门禁，再消除地图重绘中的整层复制。这三项都能用现有入口单独验收。

2026-12-02 在 Windows 上评估了 `main@03cf46b` 的默认 Civ Atlas 生成链路、应用发布与显示、配方兼容和 CI。交稿时复核至 `9fca717`，下列三项问题对应的代码和工作流仍在。下文的运行结果均来自 `03cf46b`。

## 值得保留的设计取舍

**由地图用途决定求解精度。** 大陆与海岸允许采用作者指定的程序化初态。全球海陆、水文和气候在声明的真值层上求解，放大地图时从细床与连通规则派生显示。Atlas 的草稿、标准档采用季节诊断气候，高档保留分层环流。这样可以替换耗时模型，同时为作者、绘制和导出保留相同的地理解释。[真值与显示尺度](superpowers/specs/2026-11-03-world-truth-scope-design.md#L47) · [实际档位选择](../src/world/natural/atlas_terrain.rs#L61)

**世界身份贯穿生成与显示。** Atlas 在地形、气候和径流就绪后封装快照，校验水量和字段来源。应用准备 GPU 数据和最终替换地图时都检查构建请求。一个有代表性的测试用两颗种子生成格数相同的世界，确认呈现层会拒绝把一张地图的几何与另一张的字段拼在一起。它保护了着色和点选读数的一致性。[快照校验](../src/world/natural/atlas_terrain.rs#L906) · [发布时的请求检查](../src/app.rs#L2766) · [等格数异源测试](../tests/spherical_presentation_integration.rs#L218)

**不同编辑具有不同的失效范围。** 工程文件从实际阶段图收集生成器版本，并按历史格式校验旧配方。作者会话分别记录完整配方和地形配方的身份，因此改矿藏名称或外观可以保留正在进行的地形构建。下面的矿藏修复应保留这项性质。[生成器版本来源](../src/app/project_file.rs#L191) · [地形修订与发布资格](../src/app/authoring.rs#L354)

## 优先修复项

### 1. 矿藏改名、改色后，显示结果取决于缓存历史

**复现。** 用生产阶段图构建种子 42 的 Atlas 草稿世界，请求 12,000 格，实际得到 11,333 个来源格。首次生成默认矿藏后，将铁矿 `iron` 的名称改为 `Review edit`，RGB 改为 `[1, 2, 3]`。固定同一份地形、成矿环境和种子，再分别运行矿藏阶段。

- 复用原阶段缓存，命中 1 次，返回首次生成的同一个产物对象。铁矿仍为旧名称、旧色 `[198, 92, 68]`。
- 使用空缓存，返回新名称和新色 `[1, 2, 3]`。两次结果的矿藏生成指纹相同。

**原因。** 矿藏请求只把影响生成的字段计入缓存身份，但输出快照同时持有完整目录。地图标记、图例和悬浮读数从该快照取名称、颜色与分类。缓存正确复用了矿点分布，也把旧样式带回了界面。上述对照直接验证了生产 API 的返回值，界面影响由取值路径确认。[请求缓存身份](../src/generators/natural/formation/atlas_terrain/minerals.rs#L1272) · [快照持有的目录](../src/world/natural/minerals.rs#L836) · [标记取色](../src/ui/spherical.rs#L3443) · [图例取名](../src/ui/spherical.rs#L3669)

**修复与验收。** 缓存继续复用矿点和潜力场，绘制时按矿种 ID 读取当前目录中的样式。用同一世界覆盖“首次生成 → 只改样式 → 缓存命中”的路径，断言矿点位置与生成指纹保持一致，标记和图例采用新样式。手动验收可运行 `cargo run --release --bin sekai`，在「世界数据配置 → 矿藏配置」修改铁矿名称和颜色，再到「矿藏」视图核对图例、矿点与悬浮读数。[编辑入口](../src/app/mineral_panel.rs#L483)

### 2. GPU 专项执行零项测试仍成功，正式发布缺少测试依赖

**复现。** CI 使用精确匹配运行已移除的 `gpu::field::renderer::tests::offscreen_scalar_and_category_match_cpu_reference`。本机按原选择器得到 `0 passed`、退出码 0。工作流设置的必需 GPU 环境变量也沿用旧名称。换用当前测试名，并用下列 PowerShell 命令强制要求 GPU 设备，实际执行 1 项并通过。[专项工作流](../.github/workflows/rust.yml#L61) · [当前测试](../src/gpu/spherical/renderer.rs#L4547) · [必需设备开关](../src/gpu/spherical/renderer.rs#L4784)

```powershell
$env:SEKAI_REQUIRE_SPHERICAL_GPU = '1'
cargo test --release --lib gpu::spherical::renderer::tests::offscreen_map_and_unlit_globe_scalar_and_category_match_cpu_colors -- --exact
```

**修复与验收。** 将 GPU 专项接到当前测试和环境变量，并确保精确选择器命中零项时作业失败。正式版的 `release.needs` 应纳入 `test` 和修正后的 `field_display_gpu`。验收时，正常运行应报告 1 项通过，临时使用不存在的测试名应让专项失败，主测试或 GPU 专项失败时正式发布应被阻止。[正式版依赖](../.github/workflows/rust.yml#L211)

### 3. 地图重绘会深拷贝已发布的矿藏快照

**调用和成本。** `TemplateApp::update` 约 950 行，作者输入、后台构建与画布绘制在同一更新入口汇合。中央地图每次取已发布矿藏时，`active_mineral_layer_arc` 都执行 `Arc::new(art.snapshot().clone())`。快照拥有逐矿种的逐格 `Vec<f32>`，开启悬浮面板还会再取一次。按仓库实测样本中的 13 矿种、34,031 格计算，仅适宜度数组每次就复制 1,769,612 字节，约 **1.69 MiB**。这是按数据结构计算的复制量，实际帧时收益仍待测量。[中央地图读取](../src/app.rs#L3257) · [深拷贝位置](../src/app.rs#L2824) · [逐格数组](../src/world/natural/minerals.rs#L843) · [样本规模](superpowers/specs/2026-12-03-mineral-deposits-design.md#L77)

**修复与验收。** 让中央地图和悬浮面板借用同一份已发布快照，或共享已有的 `Arc`。连续重绘同一张地图并打开悬浮面板，两处读取应指向同一份分配。若与第一项一起实施，分别验证“已发布数据共享”和“样式更新可见”这两个契约。

## 其他维护线索

- 单元测试构建下，`WorldPipeline::default()` 选择 `LegacyFoundation`，产品构建则选择 `CivAtlas`。依赖小网格的夹具可以显式指定旧管线，让默认入口测试覆盖玩家实际使用的路径。[管线默认值](../src/app/pipeline.rs#L34)
- 根 Cargo workspace 只有 `sekai`。地形 crate 作为路径依赖被编译，其源码中的 36 个 Rust 测试不在根包 Test Suite 的执行范围内，其中包含与上游随机流、噪声的对照。维护地形移植时，应显式运行该 crate 的测试。[根包依赖](../Cargo.toml#L29) · [上游对照测试](../crates/civ-atlas-terrain/src/tests.rs#L9)
- README 将湖蒸发列为未包含，当前 Atlas 径流代码已逐月扣除湖蒸发并记账，界面提示与实现一致。建议统一面向地图作者的水文说明，尤其是导出数据中“初始湖泊库存”和“月度蒸发流率”的区别。[README](../README.md#L102) · [径流账本](../src/generators/natural/formation/atlas_terrain/runoff.rs#L345) · [界面说明](../src/ui/field/localization.rs#L44)

## 验证范围

原评估运行了格式检查、严格 workspace Clippy 和 wasm32 库检查，均通过。Release 定向测试共 **70 项通过**，其中引擎执行 26 项、构建取消 7 项、作者会话与工程文件 32 项、Atlas 水文账本 1 项、跨视图发布与拾取 3 项、强制 GPU 离屏颜色对照 1 项。另有 1 项依赖外部历史工程文件的测试按原标记忽略。矿藏缓存对照单独执行。

本轮证据覆盖上述代码路径和离屏渲染。当前版本从点击生成到地图可交互的耗时，以及编辑场景的最终视觉体验，仍需按项目口径在 UI 中验收。[时延与交互验收口径](../AGENTS.md#L134)
