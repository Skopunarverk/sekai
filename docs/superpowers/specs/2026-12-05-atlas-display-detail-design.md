# Atlas 显示层微地形与连续岸线

## 范围

细化从 Atlas 封存的 `FineTerrain` 床面和海湖连通图读取。细节系数由相邻源站高差、源站间距与 `rugged` 推得，随源面重心权重变化。发布仍使用原有地形、水量、河网、气候和身份。显示微地形没有独立拓扑或水量，检查器将显示层读数标为「未解析细节」。中心化纹理用于减小有限视图里的高程偏差，父格的面积和水量继续读取封存值。

## 接入与验收

- `AtlasMicroDetail` 用地表三维坐标计算随层级淡入的倍频细节。陆海频带由 `LAMBDA_START_M` 接续原细床频率。湖岸频带从 `LAMBDA_LAKE_START_M` 起步，靠近湖面时增强，在深湖内和原湖站节点处衰减。湖岸邻域内，连通图仍决定可绘制湖水的范围。
- 源站高差与站间距的比值决定振幅尺度和 Hurst 指数。`DEEP_OCEAN_M` 以下减弱海床纹理。振幅、岸带宽度和阴影混合权重是显示参数。它们控制地图可读性与扰动幅度，未用于水文推算。
- 网格批次在共享顶点采样床面，用实际球面半径与高程构造空间三角形。面法向按面积加权到顶点后，以多向斜射光计算陆地阴影。投影断点继承源三角形的床高、阴影和连通权重。片元按插值床高与海湖平面比较，在约一个像素内混合岸线两侧的色彩。
- 地图和球体的检查器从已安装三角形读取插值床面与水陆类别。地图使用投影后的平面权重，跨经线时也使用上传网格的裁切片段。抗锯齿带内的读数对应像素中心所在一侧。
- 从工作区运行 `cargo run --release`，选择 Civ Atlas 并生成地图。在「高程」视图逐步放大山地、海岸和内陆湖，观察山脊纹理、连续岸线与平静的湖心。点击岸线两侧核对当前 LOD 的高程、水陆类别和显示水深。切换植被带或柯本气候，检查陆地阴影仍可辨识。用球体视图和跨日期变更线的地图再核对一次。

## 每项承重技术的出处

- 海岸尺度律来自 Mandelbrot（1967），空间梯度噪声来自 Perlin（1985）。局部谱斜率、脊式倍频叠加和粗到细的反馈沿用 Musgrave、Kolb 与 Mace（1989）及 `noise` 0.9 的 `RidgedMulti`。本实现以相邻相位的脊函数差抵消常量偏移，保留粗频对细频的权重。[Mandelbrot](https://doi.org/10.1126/science.156.3775.636) · [Perlin](https://doi.org/10.1145/325165.325247) · [Musgrave 等](https://doi.org/10.1145/74333.74337) · [RidgedMulti](https://docs.rs/noise/0.9.0/noise/struct.RidgedMulti.html)
- 采样频带随叶片边长按 Nyquist 上限停用。末倍频的三次平滑权重参考计算机图形学的尺度带平滑。`LAMBDA_START_M` 和 `LAMBDA_LAKE_START_M` 取自本次设计要求，分别对应生产 `FineScale::Four` 的纹理截止附近与较宽的湖岸缺失频带。切平面域变形参考 Quílez 的低频坐标扰动，位移随目标波长减小。[Cook 与 DeRose（2005）](https://graphics.pixar.com/library/WaveletNoise/) · [Quílez](https://iquilezles.org/articles/warp/)
- 按面积合并三角形法向沿用 libigl 的顶点法向计算。坡面光照使用 Horn（1981）的法向与光向关系，斜向权重来自 Mark（1992）。浅混合用于保留高程色与专题色的可读性。[libigl 顶点法向](https://libigl.github.io/tutorial/#normals) · [Horn](https://doi.org/10.1109/PROC.1981.11918) · [Mark](https://pubs.usgs.gov/of/1992/of92-422/of92-422.pdf)
- 地图和正交球体采用与 WGSL 相同的三角形仿射插值。用 `fwidth` 估计屏幕上的阈值变化，海陆高程色表和湖水色来自 `view::palette`。[WGSL 插值](https://www.w3.org/TR/WGSL/#interpolation) · [WGSL 导数](https://www.w3.org/TR/WGSL/#fwidth)
