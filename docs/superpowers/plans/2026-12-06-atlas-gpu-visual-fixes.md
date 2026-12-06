# Atlas 实机截图修正

基线 `810a67f` 的 1280×720 Vulkan 截图提供本次视觉对照。修正在 `lod-detail-fix` 工作区实施。范围包含 Atlas 的显示床面、专题地图和道路显示几何。

- [x] `03_coast_256x` 与 `04_lake_48x` 的岸线。在批次的共享顶点图内补齐相连的浅海，再提升安全干岸掩码。湖泊溢流口用源面重心坐标与限带噪声生成连续掩码。检查器读取安装网格内的同一水陆判据。
- [x] `05_biome_24x` 的植被分界。从现有 Whittaker–Ricklefs 分类器生成压缩查表，通过现有色板缓冲发布。片元与检查器按插值后的年均温和年降水量查同一表。
- [x] `02_coast_48x` 的微地形。按球面扇区边长选择微地形截止波段，并采用本轮截图指定的阴影参数。
- [x] `04_lake_48x` 的道路。候选检查两条子段，近水才扩大走廊。两次锚定平滑保留各自的干陆弯道。
- [x] 格式、Clippy、WASM 检查、Naga 及六组目标测试通过。本机 Release 程序位于 `target/native-release/release/sekai.exe`，Web Release 打包通过。
- [ ] 界面验收时以同一组机位复看上述截图，并点选海湖岸线与植被带色块两侧。

## 每项承重技术的出处

- 连通补齐采用广度优先图搜索（Cormen 等，《Introduction to Algorithms》第 4 版，第 20 章）。细床与连通掩码沿用原显示设计，溢流口扰动沿用 Perlin 和限带采样。[Atlas 显示层设计](../specs/2026-12-05-atlas-display-detail-design.md)
- 生态查表在箱中心评估原 Whittaker–Ricklefs 分类器。温度、降水采样域与表分辨率来自此次截图修正。连续纹理坐标、缓冲读取与片元导数沿用 WGSL 规范。[WGSL](https://www.w3.org/TR/WGSL/#interpolation)
- 显示带宽按规则三角格点间距与六角形扇区边长的几何比取值。道路保留既有 M1/M2 地形成本及 Chaikin（1974）四分点平滑。走廊、检查点和阴影参数来自本轮截图裁定。[河流与道路显示计划](2026-12-06-atlas-vector-detail.md)
