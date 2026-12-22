# HDR 直通可行性評估

評估日期:2026-12-22。只評估,沒有改動程式。使用者的螢幕是否支援 HDR、Windows 的 HDR 是否開啟都**未知**,所以沒有做任何「真的顯示在螢幕上」的測試。

標示:

- **[實測]** 這次在開發機上用隨附的 `libmpv-2.dll` / ANGLE 執行並讀回結果(不開視窗、不改系統設定)
- **[文件]** 官方文件或原始碼這樣寫,沒有另外測
- **[推論]** 依上面兩者推斷,動工前要先用第 6 節的實驗確認

## 1. 結論

**技術上可行,而且比預期容易,建議先做 2~3 天的實驗再決定。**

隨附的 libmpv 有「合成輸出」模式:`vo=gpu-next` 不建立視窗,直接交出一個 10 位元 HDR 的 DXGI swap chain。
把它用 DirectComposition 放在播放器介面的**下層**,介面維持現在的 egui + ANGLE,亮度由 Windows 自動合成(方案 C)。
目前的繪圖路徑保留,只有「Windows 已開啟 HDR + 影片是 HDR + 使用者打開選項」時才切換。

不建議修改現有的 8 位元繪圖路徑來輸出 HDR(方案 A),也不建議為此更換整個介面框架(方案 E)。

最大的未知數是:egui 的視窗能不能透過 ANGLE 變成透明,讓下層的影片露出來。這點不成立,就改用方案 D。

## 2. 為什麼現在不能輸出 HDR

```
libmpv(render API / OpenGL)→ RGBA8 紋理 → egui 畫成一張貼圖 → ANGLE 或 WGL 的 8 位元 sRGB 視窗 → DWM
```

1. **8 位元**:mpv 的渲染目標與視窗都是 8 位元(`src/gfxplan.rs` 的 `fbo_candidates(8, …)`)。HDR10 需要 10 位元。
2. **沒有色彩空間標記**:Windows 把沒有標記的視窗當成 sRGB,最亮只到「SDR 白」。要呼叫 `SetColorSpace1` 或使用 FP16 才會當成 HDR **[文件]**([Microsoft][ms-hdr])。
3. **ANGLE 不提供這個設定**:隨附的 ANGLE 有 10 位元與 FP16 的視窗設定,但顯示端的擴充清單沒有任何 `EGL_EXT_gl_colorspace_*` **[實測]**。
   目前的 ANGLE 主線在 D3D11 後端也沒有呼叫 `SetColorSpace1`,一般視窗用的是舊式的 `DISCARD` / `SEQUENTIAL` 交換方式 **[文件]**([原始碼][angle-win]);Microsoft 要求 HDR 使用 flip 模式。
4. **合成在同一張圖上**:介面和影片畫在同一個表面。表面一旦變成 HDR,egui 的顏色、混色、字型也都要改成 HDR 的亮度,否則介面會偏暗或過亮。

所以現在 HDR 影片一律由 mpv 做色調映射(tone mapping)成 SDR,在 SDR 螢幕上這是正確的做法。

## 3. libmpv 提供什麼

隨附版本:mpv `v0.42.0-38-gbcde6b93c`(`libs/libmpv-source.txt`),client API 2.6 **[實測]**。

| 功能 | 結果 | 來源 |
| :--- | :--- | :--- |
| render API(目前使用)的 `target-colorspace-hint` | **不支援**,只有 `vo=gpu-next` 有 | [文件][mpv-opt] |
| render API 用的渲染器 | 舊的 `gpu`,不是 gpu-next(libplacebo) | [原始碼][mpv-libgpu] |
| render API 直接畫到 PQ / BT.2020 目標 | **可以**,由 `target-trc=pq`、`target-prim=bt.2020` 指定;swap chain 與色彩標記要自己處理 | [實測] |
| render API 的 **Direct3D 11 後端**(0.42 新增) | **可以**,直接畫到自己建立的 `R10G10B10A2` 或 `FP16` 紋理,不必經過 ANGLE | [實測]、[標頭檔][mpv-d3d11] |
| `vo=gpu-next` + `d3d11-output-mode=composition` | **可以**,不建立視窗,從 `display-swapchain` 屬性取得 swap chain | [實測]、[文件][mpv-opt] |
| `wid`(嵌入既有視窗) | 支援;mpv 會建立填滿父視窗的子視窗 | [文件][mpv-opt] |

實測數據:

- D3D11 render API,目標為 `R10G10B10A2` + PQ:SDR 白輸出 594 / 1023,等於 PQ 的 203 nits;標記為 PQ 的 50% 灰在 `target-peak=10000` 時原樣輸出(513 / 1023),在 `target-peak=1000` 時被壓低成 451。
  也就是說「直通」與「依螢幕亮度映射」都做得到,取決於 `target-peak`。
- FP16 線性目標:SDR 白是 1.0。Windows 的 scRGB 定義 1.0 = 80 nits,所以走這條路要自己再乘上 203 / 80。
- 合成模式:PQ 來源加上 `target-colorspace-hint=yes`,swap chain 是 `R10G10B10A2`、輸出目標是 PQ / BT.2020;指定 `rgba16f` 時是 FP16、scRGB。
- 開發機上 `target-colorspace-hint=auto` 的結果是 SDR(gamma 2.2)。原因可能是螢幕不是 HDR 模式,也可能是合成模式沒有視窗、無法判斷所在的螢幕,**沒有確認**。

測試都用 lavfi 產生的純色畫面(以 `format` 濾鏡標記成 PQ),沒有測真正的 HDR10 / HLG / 杜比視界影片。

## 4. Windows 需要什麼

以下都是 **[文件]**([Microsoft][ms-hdr]):

- **swap chain**:必須是 flip 模式。二選一:
  - `R10G10B10A2_UNORM` + `SetColorSpace1(G2084 / P2020)`:HDR10,最省頻寬,適合影片;不能有透明度。
  - `R16G16B16A16_FLOAT`:scRGB,不需要標記,可以有透明度,但頻寬加倍。
- **判斷螢幕**:`IDXGIOutput6::GetDesc1` 的 `ColorSpace` 是 `G2084_NONE_P2020` 才是 HDR 已開啟;視窗移到其他螢幕、使用者開關 HDR 都要重新判斷。
- **SDR 介面的亮度**:HDR 與 SDR 分成**不同的表面**、交給系統合成時,Windows 會自動把 SDR 調到使用者設定的亮度;自己合成在同一個表面時就要自己算。這是分層方案最大的優點。
- **HDR 中繼資料**:Microsoft 已不建議使用 `SetHDRMetaData`,因為不保證會送到螢幕,各家螢幕的反應也不一致;建議由程式把畫面映射到螢幕回報的亮度範圍([說明][ms-meta])。
  mpv 的 `target-colorspace-hint-mode=target`(預設)就是這個做法,所以「直通」不必追求原封不動。
- **螢幕是 SDR 時**輸出 HDR 不會出錯,但超出範圍的部分會被直接截斷,效果比現在的色調映射差。所以 SDR 螢幕必須維持現在的路徑。

## 5. 方案比較

工作量是依現有程式碼估計的人工開發天數,含測試,不含等待使用者實機確認的時間。

| 方案 | 做法 | 工作量 | 可行性 |
| :--- | :--- | :--- | :--- |
| A | 讓現有的 ANGLE 視窗變成 HDR | 15~25 天,還要自行維護 ANGLE | 不建議 |
| B | D3D11 render API → 自己的 HDR swap chain → 放在介面下層 | 10~15 天 | 可行,C 的備案 |
| **C** | **`gpu-next` 合成輸出 → 放在介面下層** | **8~12 天** | **建議** |
| D | mpv 的 `wid` 子視窗 + 介面放在另一個透明視窗 | 8~12 天 | 可行,但操作問題多 |
| E | 介面改用 wgpu / 原生 D3D11,全部在 HDR 表面合成 | 30 天以上 | 不建議 |
| F | HDR 影片交給另開的 mpv 視窗播放(沒有本播放器的介面) | 1~2 天 | 只適合當作驗證工具 |

### A. 現有視窗改成 HDR

要修改 ANGLE 才能標記色彩空間與使用 flip 模式,`vendor/glutin`、`vendor/eframe` 也要改,再加上 egui 著色器改成線性 HDR 混色。
原生 OpenGL(NVIDIA 目前使用的路徑)沒有對應的標準做法。每次更新 ANGLE 都要重新編譯。

### B. D3D11 render API + 分層

```
視窗 ┬─ 上層:egui(ANGLE,透明背景,sRGB)
     └─ 下層:影片 swap chain(R10G10B10A2 / PQ)← libmpv 的 D3D11 render API
```

- 優點:沿用 render API 的畫面排程與控制;D3D11VA 解碼直接使用同一個裝置,NVIDIA 也不必走會花屏的 ANGLE 直通路徑 **[推論]**。
- 缺點:swap chain、色彩標記、螢幕亮度查詢都要自己寫;渲染器是舊的 `gpu`,HDR 品質與杜比視界支援不如 gpu-next。

### C. gpu-next 合成輸出 + 分層(建議)

和 B 相同的分層,但下層由 mpv 自己建立並顯示:

1. HDR 模式時以 `vo=gpu-next`、`gpu-context=d3d11`、`d3d11-output-mode=composition` 啟動影片輸出。
2. 讀取 `display-swapchain`,掛到 DirectComposition 的下層目標。每個視窗可以有上、下兩個目標 **[文件]**([Microsoft][ms-dcomp]);ANGLE 的 DirectComposition 模式使用的是上層 **[文件]**([原始碼][angle-win])。
3. 視窗大小改變時更新 `d3d11-composition-size`;影片區域改用 mpv 的 `video-margin-ratio-*` 等屬性控制位置。
4. egui 在影片區域畫成透明,其餘照舊。

- 優點:色彩標記、亮度映射、杜比視界、10 位元都由 mpv 處理;介面的亮度由 Windows 處理。
- 缺點:影片不再是 egui 的紋理。目前直接使用這張紋理的功能(縮放平移、轉場快照、音樂背景取色、截圖比對等)要逐一確認,改用 mpv 屬性,或在 HDR 模式停用。
- 未確認 **[推論]**:
  - ANGLE 的 DirectComposition 是否能經由 eframe / glutin 啟用並取得透明背景(兩者都要小改)。
  - 播放中從 `vo=libmpv` 切到 `gpu-next` 能否順利切換,還是要重新載入檔案。
  - 合成模式下 mpv 判斷不出螢幕亮度時,要由播放器查詢後設定 `target-peak`。

### D. 子視窗 + 透明介面視窗

mpv 自己管理子視窗,是最多人使用的嵌入方式。但子視窗會蓋住父視窗的內容,介面必須放在另一個跟著移動的透明視窗。
拖曳、縮放、Alt+Tab、工作列縮圖、輸入法、焦點與無障礙都要處理;本專案的 `fsoverlay.rs` 已有過類似的疊層視窗,可作為參考。

### E. 更換繪圖後端

vendor 的 eframe 有 wgpu 後端,但 libmpv 的 render API 沒有 wgpu / Vulkan / D3D12 介面,仍然需要跨 API 共用紋理,而且整個介面要重新驗證。只為 HDR 不值得。

## 6. 建議的實驗(2~3 天,每一步不成立就停)

需要一台已開啟 HDR 的螢幕,以及 HDR10、HLG、SDR 的測試影片各一段。

| 步驟 | 內容 | 通過條件 | 時間 |
| :--- | :--- | :--- | :--- |
| 1 | 獨立的小程式:一個視窗,只掛 mpv 的合成 swap chain | HDR 影片的亮部明顯超過 SDR 白;與獨立的 mpv 看起來相同 | 0.5 天 |
| 2 | 同一個程式在上層加一個半透明的 SDR 圖層 | 介面亮度與其他視窗的白色相同,混色正常 | 0.5 天 |
| 3 | 上層換成 eframe + ANGLE,影片區域透明 | 影片透得出來,按鈕、字型正常;閒置時不增加 GPU 用量 | 1 天 |
| 4 | 播放中切換 SDR / HDR 路徑、移到另一個螢幕、開關 Windows HDR | 不閃黑、不當掉;切換在 1 秒內 | 0.5~1 天 |

步驟 1、2 失敗 → 改試方案 B 的下層。步驟 3 失敗 → 改試方案 D。都不成立就維持現狀。

沒有 HDR 螢幕時,步驟 3 與大部分的步驟 4 仍可先做(用 SDR 影片驗證分層),但**不能**確認亮度與顏色。

## 7. 正式實作時的風險

除另外標示,以下都是 **[推論]**。

| 項目 | 風險 | 處理方向 |
| :--- | :--- | :--- |
| 疊加控制列、字幕、彈幕 | 要改成透明層;mpv 字幕改由影片層繪製,亮度可能不同 | 用 mpv 的字幕亮度設定調整,步驟 2 一併確認 |
| 截圖 | 視窗截圖拿不到影片層;HDR 截圖存成 PNG 會變色 | 一律使用 mpv 的截圖功能並轉成 SDR |
| 全螢幕動畫 | `fsanim.rs` 需要目前畫面的快照 | HDR 模式直接切換,不做動畫 |
| 迷你模式、視窗縮放 | 兩層的大小更新不同步,邊緣可能閃動 | 縮放時先由 DirectComposition 拉伸,停止後再更新大小 |
| 雙顯示卡筆電 | mpv 與 ANGLE 可能選到不同顯示卡,多一次複製或無法顯示 | 用 `d3d11-adapter` 指定和螢幕相同的顯示卡 |
| 多螢幕 | 移到 SDR 螢幕時亮部會被截斷 | 依視窗中心所在的螢幕切換路徑 |
| Auto HDR、驅動程式的 RTX HDR | 可能重複處理 | HDR 模式的說明中提醒關閉 |
| 耗電 | 10 位元與兩層合成增加 GPU 用量 | 只在播放 HDR 影片時啟用,並量測 |
| 舊系統 | Windows 10 1709 才有完整的 HDR 支援 **[文件]** | 不符合時不顯示選項 |

## 8. 建議

1. 現在維持 HDR → SDR 色調映射,不變動。
2. 先確認你的螢幕是否支援 HDR、Windows 的「使用 HDR」是否開啟。**如果沒有 HDR 螢幕,這項功能對你沒有好處,建議不做。**
3. 有 HDR 螢幕時,進行第 6 節的實驗;步驟 3 通過後再安排方案 C(8~12 天),以「實驗功能」、預設關閉的方式加入。

[mpv-opt]: https://github.com/mpv-player/mpv/blob/bcde6b93cc/DOCS/man/options.rst
[mpv-libgpu]: https://github.com/mpv-player/mpv/blob/bcde6b93cc/video/out/gpu/libmpv_gpu.c
[mpv-d3d11]: https://github.com/mpv-player/mpv/blob/bcde6b93cc/include/mpv/render_d3d11.h
[angle-win]: https://chromium.googlesource.com/angle/angle/+/refs/heads/main/src/libANGLE/renderer/d3d/d3d11/win32/NativeWindow11Win32.cpp
[ms-hdr]: https://learn.microsoft.com/en-us/windows/win32/direct3darticles/high-dynamic-range
[ms-meta]: https://learn.microsoft.com/en-us/windows/win32/api/dxgi1_5/nf-dxgi1_5-idxgiswapchain4-sethdrmetadata
[ms-dcomp]: https://learn.microsoft.com/en-us/windows/win32/api/dcomp/nf-dcomp-idcompositiondevice-createtargetforhwnd
