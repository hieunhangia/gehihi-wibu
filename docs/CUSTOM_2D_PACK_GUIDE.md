# Hướng dẫn tạo Custom Layered 2D PNG Pack

Tài liệu này hướng dẫn chi tiết cách thiết kế, cấu hình tệp `avatar.json` và đóng gói một nhân vật 2D nhiều lớp (**Custom Layered 2D PNG Pack**) cho **gehihi-talking-desktop-wibu**.

Mọi thông số và hành vi trong tài liệu được đối chiếu trực tiếp từ mã nguồn bộ nạp (`src/avatar/pack2d.rs`, `src/avatar/catalog.rs`) và bộ kết xuất (`src/ui/avatar_canvas.rs`, `src/avatar/state.rs`).

---

## 1. Cấu trúc thư mục & Cách nạp vào ứng dụng

Mỗi pack 2D là một thư mục chứa tệp cấu hình `avatar.json` và các tệp ảnh `.png` nền trong suốt (RGBA).

Ví dụ cấu trúc thư mục khuyến nghị:

```text
avatars/
└── mika_2d/
    ├── avatar.json
    └── layers/
        ├── back_hair.png
        ├── body.png
        ├── head.png
        ├── eye_white.png
        ├── pupil.png
        ├── eyelid_open.png
        ├── eyelid_half.png
        ├── eyelid_closed.png
        ├── eyebrow_neutral.png
        ├── eyebrow_happy.png
        ├── mouth_closed.png
        ├── mouth_aa.png
        ├── mouth_ih.png
        ├── mouth_ou.png
        ├── mouth_ee.png
        ├── mouth_oh.png
        ├── front_hair.png
        ├── hand_wave.png
        └── effect_sparkle.png
```

> **Lưu ý:** Bạn có thể đặt ảnh `.png` cùng cấp với `avatar.json` hoặc trong thư mục con (ví dụ `layers/...`), miễn là đường dẫn trong `avatar.json` là đường dẫn tương đối hợp lệ.

### Cách sử dụng pack
1. **Đặt vào thư mục `avatars/`:**
   - Mặc định ứng dụng đọc từ thư mục `avatars/` nằm cùng cấp với tệp thực thi (hoặc thư mục cấu hình qua biến `GEHIHI_AVATAR_DIR`).
   - Nếu `avatars/` chỉ có **1 model duy nhất**, ứng dụng tự động nạp model đó khi khởi động.
   - Nếu `avatars/` có **từ 2 model trở lên**, hãy đặt `GEHIHI_AVATAR_MODEL` trong `.env` khớp với tên thư mục (ví dụ `mika_2d`) hoặc trường `name` trong `avatar.json` (không phân biệt hoa/thường ASCII).
2. **Kéo thả trực tiếp (Drag & Drop):**
   - Khi ứng dụng đang chạy, bạn có thể kéo thả trực tiếp **thư mục pack** hoặc tệp **`avatar.json`** vào cửa sổ nhân vật để nạp ngay lập tức.

---

## 2. Đặc tả tệp `avatar.json`

### Cấp gốc (Manifest)

| Trường | Kiểu | Bắt buộc | Mặc định | Mô tả |
| :--- | :--- | :---: | :--- | :--- |
| `version` | Số nguyên (`u32`) | Không | `1` | Phiên bản định dạng manifest. Hiện tại chỉ chấp nhận giá trị `1`. |
| `name` | Chuỗi (`string`) | **Có** | — | Tên hiển thị của nhân vật (không được rỗng hoặc chỉ chứa khoảng trắng). |
| `canvas_width` | Số thực (`f32`) | Không | `512.0` | Chiều rộng canvas thiết kế gốc tính theo pixel (phải `> 0` và hữu hạn). |
| `canvas_height` | Số thực (`f32`) | Không | `512.0` | Chiều cao canvas thiết kế gốc tính theo pixel (phải `> 0` và hữu hạn). |
| `layers` | Mảng (`Layer2DSpec[]`) | **Có** | — | Danh sách các lớp ảnh PNG (phải có ít nhất `1` lớp). |

### Từng phần tử trong `layers`

| Trường | Kiểu | Bắt buộc | Mặc định | Mô tả |
| :--- | :--- | :---: | :--- | :--- |
| `id` | Chuỗi (`string`) | **Có** | — | Mã định danh duy nhất cho lớp (không được rỗng). |
| `file` | Chuỗi (`string`) | **Có** | — | Đường dẫn tương đối tới tệp `.png` tính từ thư mục chứa `avatar.json`. |
| `role` | Chuỗi (`enum`) | **Có** | — | Vai trò của lớp — quyết định cách lớp chuyển động theo cử chỉ/ánh mắt (xem mục 3). |
| `z_index` | Số nguyên (`i32`) | Không | `0` | Thứ tự xếp lớp từ dưới lên trên: số nhỏ vẽ trước (nằm dưới), số lớn vẽ sau (nằm trên). |
| `anchor` | `[f32, f32]` | Không | `[0.5, 0.5]` | Điểm neo chuẩn hóa `[ax, ay]` dùng làm điểm căn trên canvas và tâm xoay (`pivot`). |
| `offset` | `[f32, f32]` | Không | `[0.0, 0.0]` | Độ lệch vị trí `[dx, dy]` tính theo pixel của canvas gốc (`canvas_width × canvas_height`). |
| `scale` | Số thực (`f32`) | Không | `1.0` | Tỉ lệ phóng to/thu nhỏ của riêng lớp này (phải `> 0` và hữu hạn). |
| `eye_range` | `[f32, f32]` hoặc `null` | Không | `null` | Chỉ áp dụng cho `role: "pupil"`. Biên độ dịch chuyển tối đa `[rx, ry]` (pixel canvas gốc) khi liếc mắt. Mặc định `[6.0, 4.0]` nếu bỏ trống. |
| `sway_factor` | Số thực (`f32`) | Không | `0.0` | Hệ số đung đưa bổ sung cho `role: "back_hair"` và `"front_hair"`. Nếu `<= 0.0`, hệ thống tự dùng mặc định `0.5`. |
| `emotion_filter` | Mảng chuỗi hoặc `null` | Không | `null` | Danh sách cảm xúc cho phép hiển thị lớp này (xem mục 4). Bỏ trống/null = luôn hiện ở mọi cảm xúc. |
| `mouth_shape` | Chuỗi hoặc `null` | Không | `null` | Khẩu hình miệng yêu cầu để hiển thị lớp này (xem mục 4). Bỏ trống/null = không lọc theo miệng. |
| `blink_state` | Chuỗi hoặc `null` | Không | `null` | Trạng thái nháy mắt yêu cầu để hiển thị lớp này (xem mục 4). Bỏ trống/null = không lọc theo nháy mắt. |

> **Quy tắc bảo mật đường dẫn `file`:**
> Hệ thống từ chối đường dẫn rỗng, đường dẫn tuyệt đối (bắt đầu bằng `/` hoặc `\`), ký tự ổ đĩa Windows (`C:\...`), hoặc leo thư mục cha (`..`).

---

## 3. Vai trò lớp (`role`) và cơ chế chuyển động

Mỗi `role` gắn với một quy tắc biến đổi hình học theo thời gian thực (`60 fps`) trong `src/ui/avatar_canvas.rs`:

| `role` | Hành vi chuyển động & hiển thị | Gợi ý sử dụng |
| :--- | :--- | :--- |
| `background` | Đứng yên hoàn toàn. | Phông nền, hào quang tĩnh sau lưng nhân vật. |
| `effect` | Đứng yên hoàn toàn. | Hiệu ứng cảm xúc phủ trên cùng (lấp lánh, giọt mồ hôi, dấu hỏi...) kết hợp `emotion_filter` và `z_index` cao. |
| `body` | Nhún nhẹ theo nhịp thở (`breath`), lắc lư ngang nhẹ (`body_sway`), và nhún vai khi có cử chỉ `shrug`. | Thân, cổ, trang phục. |
| `head` | Dịch chuyển theo hướng quay đầu (`head_yaw`, `head_pitch`), nhịp thở, lắc lư nhẹ và xoay nghiêng (`head_roll`). | Khuôn mặt, tai, cổ áo gắn liền đầu. |
| `eye_white` | Chuyển động đồng bộ theo đầu (`head`). | Lòng trắng mắt. |
| `eyelid` | Chuyển động đồng bộ theo đầu (`head`). | Mí mắt / mắt nhắm (thường kết hợp `blink_state`). |
| `eyebrow` | Chuyển động đồng bộ theo đầu (`head`). | Lông mày (có thể kết hợp `emotion_filter`). |
| `mouth` | Chuyển động đồng bộ theo đầu (`head`). | Các lớp miệng (thường kết hợp `mouth_shape`). |
| `accessory` | Chuyển động đồng bộ theo đầu (`head`). | Kính, kẹp tóc, tai nghe, nơ trên đầu. |
| `pupil` | Chuyển động theo đầu (`head`) **cộng thêm** dịch chuyển theo ánh mắt (`eye_x * rx`, `-eye_y * ry`) theo `eye_range` (mặc định `[6.0, 4.0]`). | Tròng đen / con ngươi (nên vẽ nằm gọn trên `eye_white`). |
| `back_hair` | Chuyển động theo đầu (`head`) và xoay đung đưa thêm theo `sway_factor`, `head_roll` và `body_sway`. | Tóc dài phía sau lưng (`z_index` nhỏ hơn `body`/`head`). |
| `front_hair` | Chuyển động tương tự `back_hair`. | Tóc mái, tóc mai phía trước khuôn mặt (`z_index` lớn hơn mắt/lông mày). |
| `hand_wave` | **Chỉ hiển thị** khi AI kích hoạt cử chỉ vẫy tay (`wave`). Khi hiện, tay trượt từ dưới lên và lắc qua lại. | Bàn tay vẫy chào. |

---

## 4. Bộ lọc hiển thị động (`mouth_shape`, `blink_state`, `emotion_filter`)

Một lớp chỉ được vẽ khi thỏa mãn **đồng thời** tất cả các bộ lọc được khai báo trên lớp đó.

### 4.1. Khẩu hình miệng (`mouth_shape`)

Hệ thống phân tích âm thanh đầu ra (lip-sync) và ánh xạ sang các trạng thái rời rạc sau:

| Giá trị | Ý nghĩa | Điều kiện kích hoạt |
| :--- | :--- | :--- |
| `"closed"` | Miệng khép | Khi độ mở miệng `mouth_open < 0.08`. |
| `"aa"` | Âm **A** | Khi đang mở miệng và nguyên âm `aa` chiếm ưu thế. |
| `"ih"` | Âm **I** | Khi đang mở miệng và nguyên âm `ih` chiếm ưu thế. |
| `"ou"` | Âm **U** | Khi đang mở miệng và nguyên âm `ou` chiếm ưu thế. |
| `"ee"` | Âm **E** | Khi đang mở miệng và nguyên âm `ee` chiếm ưu thế. |
| `"oh"` | Âm **O** | Khi đang mở miệng và nguyên âm `oh` chiếm ưu thế. |
| `"open"` | **Mọi trạng thái mở miệng** | Khớp với tất cả khẩu hình khi không phải `"closed"` (`aa`, `ih`, `ou`, `ee`, `oh`, `open`). |

> **Mẹo thiết kế nhanh:**
> - Nếu muốn làm lip-sync tối giản chỉ với **2 ảnh miệng**, bạn chỉ cần tạo `"mouth_shape": "closed"` và `"mouth_shape": "open"`.
> - Nếu muốn lip-sync chi tiết theo 5 nguyên âm, hãy tạo đủ `closed`, `aa`, `ih`, `ou`, `ee`, `oh` (tránh dùng thêm `open` chung `z_index` để không bị vẽ đè hai lớp miệng cùng lúc).

### 4.2. Trạng thái nháy mắt (`blink_state`)

| Giá trị | Điều kiện kích hoạt | Gợi ý vẽ |
| :--- | :--- | :--- |
| `"open"` | `blink < 0.25` | Mắt mở bình thường (hoặc để trống nếu không cần viền mí trên). |
| `"half"` | `0.25 <= blink < 0.72` | Mắt khép hờ (chuyển tiếp mượt khi chớp mắt). |
| `"closed"` | `blink >= 0.72` | Mắt nhắm kín (nên che phủ vùng `eye_white` và `pupil`, hoặc kết hợp dùng `blink_state: "open"` cho `eye_white`/`pupil` nếu muốn ẩn đồng tử khi nhắm mắt). |

### 4.3. Lọc theo cảm xúc (`emotion_filter`)

Ứng dụng hỗ trợ **10 giá trị cảm xúc** (khớp với công cụ `set_avatar_state` của AI):

- `"neutral"` (mặc định)
- `"happy"`
- `"excited"`
- `"thinking"`
- `"confused"`
- `"surprised"`
- `"concerned"`
- `"sad"`
- `"playful"`
- `"focused"`

Ví dụ: chỉ hiện lớp má hồng hoặc mắt lấp lánh khi vui/hào hứng:
```json
"emotion_filter": ["happy", "excited", "playful"]
```

---

## 5. Hai cách chuẩn bị kích thước ảnh PNG (`anchor`, `offset`, `scale`)

Hệ thống tự động tính khung bao (`content_bounds`) của toàn bộ canvas và các lớp, sau đó co giãn đồng nhất (**contain-fit**) để vừa khít cửa sổ hiển thị mà không làm méo tỉ lệ ảnh.

Công thức tính tâm xoay (`pivot`) và khung vẽ của mỗi lớp trong không gian canvas gốc:
- `pivot_x = canvas_width * anchor[0] + offset[0]`
- `pivot_y = canvas_height * anchor[1] + offset[1]`
- Kích thước vẽ: `draw_w = image_width * scale`, `draw_h = image_height * scale`
- Góc trên-trái ảnh đặt tại: `(pivot_x - draw_w * anchor[0], pivot_y - draw_h * anchor[1])`

### Cách 1: Xuất toàn bộ lớp cùng kích thước Canvas (Khuyên dùng)
- Đặt kích thước canvas vẽ (ví dụ `512×512` hoặc `1024×1024`) trong Photoshop / Clip Studio Paint / Krita / GIMP.
- Xuất tất cả các lớp ra `.png` giữ nguyên đúng kích thước `canvas_width × canvas_height`, phần thừa để trong suốt.
- Trong `avatar.json`, bạn giữ mặc định `anchor: [0.5, 0.5]`, `offset: [0, 0]`, `scale: 1.0` cho mọi lớp — mọi bộ phận sẽ khớp vị trí chính xác tuyệt đối như bản vẽ gốc.
- Lưu ý riêng với `role: "hand_wave"` hoặc lớp có tâm xoay lệch: nếu muốn xoay quanh cổ tay/cổ, có thể đặt `anchor` về đúng tỉ lệ vị trí khớp xoay đó (với điều kiện ảnh full-canvas vẫn khớp tâm).

### Cách 2: Cắt sát từng lớp (Cropped PNG) để tiết kiệm RAM
- Cắt sát từng bộ phận (ví dụ `mouth_aa.png` chỉ rộng `64×48`).
- Điều chỉnh `offset: [dx, dy]` để đưa bộ phận về đúng vị trí trên canvas gốc.
- Ví dụ với canvas `512×512` và `anchor: [0.5, 0.5]`: tâm canvas là `(256, 256)`. Nếu tâm miệng nằm ở tọa độ `(256, 300)` trên bản vẽ gốc, đặt `offset: [0.0, 44.0]`.

---

## 6. Ví dụ `avatar.json` hoàn chỉnh

Dưới đây là mẫu `avatar.json` đầy đủ cho một nhân vật `512×512` có tóc đung đưa, mắt theo chuột, chớp mắt 3 trạng thái, lip-sync 5 nguyên âm, vẫy tay và hiệu ứng cảm xúc:

```json
{
  "version": 1,
  "name": "Mika 2D",
  "canvas_width": 512,
  "canvas_height": 512,
  "layers": [
    {
      "id": "back_hair",
      "file": "layers/back_hair.png",
      "role": "back_hair",
      "z_index": 1,
      "sway_factor": 0.75
    },
    {
      "id": "body",
      "file": "layers/body.png",
      "role": "body",
      "z_index": 5
    },
    {
      "id": "head",
      "file": "layers/head.png",
      "role": "head",
      "z_index": 10
    },
    {
      "id": "eye_white",
      "file": "layers/eye_white.png",
      "role": "eye_white",
      "z_index": 12,
      "blink_state": "open"
    },
    {
      "id": "pupil",
      "file": "layers/pupil.png",
      "role": "pupil",
      "z_index": 14,
      "eye_range": [7.0, 4.5],
      "blink_state": "open"
    },
    {
      "id": "eyelid_open",
      "file": "layers/eyelid_open.png",
      "role": "eyelid",
      "z_index": 16,
      "blink_state": "open"
    },
    {
      "id": "eyelid_half",
      "file": "layers/eyelid_half.png",
      "role": "eyelid",
      "z_index": 16,
      "blink_state": "half"
    },
    {
      "id": "eyelid_closed",
      "file": "layers/eyelid_closed.png",
      "role": "eyelid",
      "z_index": 16,
      "blink_state": "closed"
    },
    {
      "id": "eyebrow_default",
      "file": "layers/eyebrow_neutral.png",
      "role": "eyebrow",
      "z_index": 18,
      "emotion_filter": ["neutral", "thinking", "focused", "confused", "surprised"]
    },
    {
      "id": "eyebrow_happy",
      "file": "layers/eyebrow_happy.png",
      "role": "eyebrow",
      "z_index": 18,
      "emotion_filter": ["happy", "excited", "playful"]
    },
    {
      "id": "eyebrow_sad",
      "file": "layers/eyebrow_sad.png",
      "role": "eyebrow",
      "z_index": 18,
      "emotion_filter": ["sad", "concerned"]
    },
    {
      "id": "mouth_closed",
      "file": "layers/mouth_closed.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "closed"
    },
    {
      "id": "mouth_aa",
      "file": "layers/mouth_aa.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "aa"
    },
    {
      "id": "mouth_ih",
      "file": "layers/mouth_ih.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "ih"
    },
    {
      "id": "mouth_ou",
      "file": "layers/mouth_ou.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "ou"
    },
    {
      "id": "mouth_ee",
      "file": "layers/mouth_ee.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "ee"
    },
    {
      "id": "mouth_oh",
      "file": "layers/mouth_oh.png",
      "role": "mouth",
      "z_index": 20,
      "mouth_shape": "oh"
    },
    {
      "id": "front_hair",
      "file": "layers/front_hair.png",
      "role": "front_hair",
      "z_index": 25,
      "sway_factor": 0.65
    },
    {
      "id": "hairpin",
      "file": "layers/hairpin.png",
      "role": "accessory",
      "z_index": 28
    },
    {
      "id": "hand_wave",
      "file": "layers/hand_wave.png",
      "role": "hand_wave",
      "z_index": 30,
      "anchor": [0.75, 0.8]
    },
    {
      "id": "effect_sparkle",
      "file": "layers/effect_sparkle.png",
      "role": "effect",
      "z_index": 40,
      "emotion_filter": ["happy", "excited"]
    }
  ]
}
```

---

## 7. Checklist kiểm tra & Khắc phục lỗi thường gặp

- **Ứng dụng báo *"Không thể tải pack 2D"***:
  - Kiểm tra JSON có đúng cú pháp (không dư dấu phẩy `,` ở cuối mảng/object).
  - Kiểm tra `version` phải là `1`, `name` và `id` không rỗng, `canvas_width` / `canvas_height` / `scale` đều `> 0`.
  - Kiểm tra mọi đường dẫn `file` đều tồn tại đúng tên (phân biệt chữ hoa/thường trên Linux) và là ảnh `.png` hợp lệ.
- **Lớp miệng hoặc mắt biến mất khi nói / nháy mắt**:
  - Đảm bảo bạn có đủ các trạng thái cơ bản: ít nhất `"closed"` + `"open"` cho miệng, và `"open"` + `"half"` + `"closed"` cho mắt nếu đã gán `blink_state` cho mắt.
  - Nếu dùng `emotion_filter` cho lông mày hoặc miệng, hãy đảm bảo cả 10 cảm xúc đều được phủ qua các lớp tương ứng (hoặc để một lớp mặc định không có `emotion_filter`).
- **Đồng tử bị tràn ra ngoài lòng trắng khi liếc mắt**:
  - Giảm giá trị `eye_range` (ví dụ xuống `[4.0, 2.5]`) hoặc vẽ `eye_white` rộng hơn một chút và đặt `front_hair` / `eyelid` có `z_index` cao hơn `pupil` để che viền trên của mắt.
- **Nhân vật bị mất nền trong suốt**:
  - Đảm bảo xuất tệp `.png` ở chế độ màu **RGBA (32-bit có kênh Alpha)**, không chọn nền trắng đục khi export.
