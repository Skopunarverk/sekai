# Sekai 作品墙（Community Showcase）

这里收录使用 **Sekai** 生成和延展的世界地图、世界观设定、跑团战役、独立游戏与教学演示。

> 使用 Sekai 生成的地图画面与气候／矿藏数据可自由用于小说、跑团、设定集与独立游戏创作（无额外强制限制条款）。如果你愿意分享你的世界，欢迎通过下方入口投稿，我们会定期整理收录到本页。

- **一键投稿**：[提交作品墙投稿表单（GitHub Issue）](https://github.com/skopunarverk/sekai/issues/new?template=showcase.yml)
- **推荐署名（自愿）**：`Map generated with Sekai (github.com/skopunarverk/sekai)`
- **在线体验**：<https://skopunarverk.github.io/sekai/>

---

## 社区创作者作品（Community Creations）

> 作品墙刚刚开放征集——欢迎成为第一批登墙的创作者！[点此提交你的世界与截图](https://github.com/skopunarverk/sekai/issues/new?template=showcase.yml)（支持直接拖拽粘贴截图，也欢迎通过 PR 直接在本节追加条目）。

<!-- 社区作品将按如下卡片结构陆续收录：
| 作品与创作者 | 类型 | 简介与复现信息 | 链接 |
| --- | --- | --- | --- |
| **作品名**<br/>by 创作者 | 小说 / 跑团 / 独立游戏 | 简短介绍与 Seed（选填） | [访问](https://...) |
-->

---

## 官方演示世界（Featured Examples）

以下为使用 Sekai 当前版本实际生成并可复现的演示世界，可直接按对应种子与视图在桌面端或 [WebGPU 线上版](https://skopunarverk.github.io/sekai/) 体验。

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="images/showcase-minerals-dark.png" alt="幻想世界 13 种主导成矿带与 254 处矿点（深色主题）" width="100%" />
      <br />
      <strong>幻想世界主导成矿带与矿藏分布（v0.2.0）</strong>
      <br />
      <sub>类型：官方演示 · 深色主题 · 2D 投影</sub>
      <br />
      <sub>复现参数：Civ Atlas 来源 · 根种子 <code>27276201</code> · 36,000 格 · 标准档 · 幻想世界 13 种矿藏预设（254 处矿点）。环大陆架紫色油气带、造山带铁铜金属带与高山秘银脊一目了然。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="images/readme-hero-equal-earth.png" alt="Equal Earth 全球地形图、Imhof 山体阴影与流域河网（浅色主题）" width="100%" />
      <br />
      <strong>Equal Earth 等面积地形与流域水系</strong>
      <br />
      <sub>类型：官方演示 · 浅色主题 · Equal Earth 投影</sub>
      <br />
      <sub>展示 Imhof 山体阴影、大陆架海深、0 °C 冰冻线、高原等高线与流域汇流河网，配合右侧实时悬停检视栏可直接读取任意地点的高程、水热与气候数据。</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="images/readme-climate-overlays.png" alt="Peel (2007) 柯本气候带与行星表层风场" width="100%" />
      <br />
      <strong>柯本气候分区与行星风带叠加</strong>
      <br />
      <sub>类型：官方演示 · 浅色主题 · 多层叠加</sub>
      <br />
      <sub>展示 15 类 Peel (2007) 柯本气候分区叠加三圈表层风场矢量，适合小说与跑团设定各地的季节风向、雨林、草原、荒漠与地中海气候带。</sub>
    </td>
    <td width="50%" valign="top">
      <img src="images/readme-ocean-currents-dark.png" alt="Stommel 暖寒流海温异常与表层洋流" width="100%" />
      <br />
      <strong>Stommel 风驱大洋环流与暖／寒流</strong>
      <br />
      <sub>类型：官方演示 · 深色主题 · 海洋专题</sub>
      <br />
      <sub>展示西边界暖流与东边界寒流的海温异常及表层洋流流场，可用于推演航海贸易航线、沿岸渔场与港口气候条件。</sub>
    </td>
  </tr>
</table>

---

## 投稿与收录说明

1. **投稿方式**：点击 [作品墙投稿表单](https://github.com/skopunarverk/sekai/issues/new?template=showcase.yml) 填写作品信息并贴上截图，或直接向 `docs/SHOWCASE.md` 发起 Pull Request。
2. **版权归属**：创作者保留其作品与截图的全部权利；投稿仅授权 Sekai 在作品墙页面展示与标注来源，随时可联系修改或撤下。
3. **软件许可**：Sekai 软件本身按 [AGPL-3.0-only](../LICENSE-AGPL-3.0) 开源，不附带额外强制署名限制；上游地形出处见 [NOTICE-ATLAS.md](../NOTICE-ATLAS.md)。
