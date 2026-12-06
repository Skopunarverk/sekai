# Atlas 专题底图与等值线细化计划

**目标** 将第二阶段已批准的 Delaunay 插值、气候降尺度和连续等值线接入 Atlas 的地图、球体与检查器。

**边界** 复用 [Atlas 显示层设计](../specs/2026-12-05-atlas-display-detail-design.md) 的封存真值与显示网格。专题字段切换或月份更新继续经既有字段和叠加色缓冲发布。使用同一工作区和分支，一次提交，最多两条新增单测。

## 实施

- [x] `atlas_detail` 从已有源面采样生成海平面温度、局部海拔修正和生态类别。复用当前月值、环境递减率及 Whittaker–Ricklefs 和 Köppen 分类器。用已知山脚、山顶温度与分类变化验证。
- [x] `amplified_mesh` 与 `spherical_mesh` 传递源面和分类数据。跨经线的裁切顶点保留原边两端的源面权重。类别以叶片角点多数决定，三类相异时由首角点决定。检查器使用同一叶片类别与连续温度。
- [x] `field_layers` 与 `spherical_field.wgsl` 接通 Atlas 连续底图。片元计算色标、海湖边界和等值线，合成色以预乘透明度插值。年度视图显示霜线，月份视图显示连续高程线。Formation 和离散底图沿用既有路径。
- [x] 通过格式、Clippy、WASM 检查和指定单元套件。用 Naga 验证 WGSL 各入口。
- [ ] 界面验收。生成 Atlas，放大山脉和湖岸，切换温度、柯本气候、植被及矿产叠加，核对岸线、等值线和点击读数。跨经线切换地图中心，切换球体后复核。切换月份时检查霜线与高程线。

## 每项承重技术的出处

- 海拔递减率复用 `CLIMATE_OROGRAPHIC_LAPSE_RATE_C_PER_M`（《美国标准大气》1976）。海拔辅助气候插值参照 Hijmans 等（2005）和 Karger 等（2017）。[WorldClim](https://doi.org/10.1002/joc.1276) · [CHELSA](https://doi.org/10.1038/sdata.2017.122)
- 生态类别复用本项目 Whittaker–Ricklefs 图表与 Peel 等（2007）表 1。源面重心插值和片元导数采用 WGSL 连续插值与 `fwidth` 的定义。[Peel 等](https://hess.copernicus.org/articles/11/1633/2007/) · [WGSL](https://www.w3.org/TR/WGSL/#interpolation)
- 跨水陆混合使用 Porter–Duff 源覆盖的预乘表示。地形阴影的垂直夸张参照 Jenny 等（2021）的制图阴影对比度原则。粗细尺度倍率和域变形系数采用本阶段指定的显示值。[W3C 合成](https://www.w3.org/TR/compositing-1/#simplealphacompositing) · [Jenny 等](https://doi.org/10.1109/TVCG.2020.3030456)
