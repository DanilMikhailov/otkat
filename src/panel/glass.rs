//! Видеокарта: стекло панели рисует шейдер glass.hlsl, надписи поверх него — Direct2D.

use super::*;

/// Кнопка во время записи: на таком красном читаются белые буквы.
pub(crate) const DEEP: [f32; 3] = [0.72, 0.09, 0.09];

#[derive(Clone, Copy)]
pub(crate) enum Font {
    Title,
    Button,
    Label,
    Value,
    Small,
}

/// Проходы шейдера glass.hlsl; `Graphics::draw` называет их по номеру.
pub(crate) const PASSES: [PCSTR; 6] =
    [s!("shrink"), s!("blur_x"), s!("blur_y"), s!("slab"), s!("drops"), s!("measure")];

/// Картинка, в которую можно рисовать и из которой можно читать.
pub(crate) struct Layer {
    pub(crate) size: [u32; 2],
    pub(crate) view: ID3D11ShaderResourceView,
    pub(crate) target: ID3D11RenderTargetView,
}

pub(crate) struct Graphics {
    pub(crate) size: [u32; 2],
    pub(crate) device: ID3D11Device,
    pub(crate) context: ID3D11DeviceContext,
    pub(crate) swapchain: IDXGISwapChain1,
    pub(crate) screen: ID3D11RenderTargetView,
    /// Экран под панелью: общий дескриптор текстуры, сама текстура и её размер.
    pub(crate) backdrop: Option<(isize, ID3D11ShaderResourceView, [f32; 2])>,
    pub(crate) small: [Layer; 2],
    /// Один пиксель со средней яркостью и его копия, доступная процессору.
    pub(crate) average: (ID3D11Texture2D, Layer, ID3D11Texture2D),
    pub(crate) ink: Layer,
    pub(crate) slab: Layer,
    pub(crate) vertex: ID3D11VertexShader,
    pub(crate) pixel: Vec<ID3D11PixelShader>,
    pub(crate) constants: ID3D11Buffer,
    pub(crate) sampler: ID3D11SamplerState,
    pub(crate) canvas: Canvas,
    pub(crate) fonts: [IDWriteTextFormat; 5],
    /// Держит картинку в окне, пока жив.
    pub(crate) _hold: Hold,
}

impl Graphics {
    /// `adapter` — та же видеокарта, что снимает экран под панелью: иначе текстуру не передать.
    pub(crate) unsafe fn new(
        window: HWND,
        size: [u32; 2],
        unit: f32,
        margin: f32,
        adapter: &IDXGIAdapter1,
    ) -> Result<Self> {
        let (device, context) = open_device(adapter, D3D11_CREATE_DEVICE_FLAG(0))?;
        // Обычно в очереди до трёх кадров: ползунок и картинка под стеклом заметно отставали бы.
        device.cast::<IDXGIDevice1>()?.SetMaximumFrameLatency(1)?;

        let (swapchain, _hold) = composed(window, &device, size)?;
        let mut screen = None;
        device.CreateRenderTargetView(&swapchain.GetBuffer::<ID3D11Texture2D>(0)?, None, Some(&mut screen))?;
        let quarter = size.map(|v| v.div_ceil(4));
        let small = [layer(&device, quarter)?.1, layer(&device, quarter)?.1];
        let (dot, average) = layer(&device, [1, 1])?;
        let mut desc = D3D11_TEXTURE2D_DESC::default();
        dot.GetDesc(&mut desc);
        desc.Usage = D3D11_USAGE_STAGING;
        desc.BindFlags = 0;
        desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        let mut readable = None;
        device.CreateTexture2D(&desc, None, Some(&mut readable))?;
        let (paper, ink) = layer(&device, size)?;
        let slab = layer(&device, size)?.1;

        let mut vertex = None;
        device.CreateVertexShader(&compile(s!("vs"), s!("vs_5_0"))?, None, Some(&mut vertex))?;
        let pixel = PASSES
            .iter()
            .map(|&name| {
                let mut shader = None;
                device.CreatePixelShader(&compile(name, s!("ps_5_0"))?, None, Some(&mut shader))?;
                Ok(shader.unwrap())
            })
            .collect::<Result<_>>()?;
        let mut constants = None;
        device.CreateBuffer(
            &D3D11_BUFFER_DESC {
                ByteWidth: size_of::<Frame>() as u32,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            },
            None,
            Some(&mut constants),
        )?;
        let mut sampler = None;
        device.CreateSamplerState(
            &D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            },
            Some(&mut sampler),
        )?;

        let canvas = Canvas::new(&paper.cast::<IDXGISurface>()?, unit, margin)?;
        let font = |weight, size| canvas.font(weight, size);
        Ok(Self {
            size,
            screen: screen.unwrap(),
            backdrop: None,
            small,
            average: (dot, average, readable.unwrap()),
            ink,
            slab,
            vertex: vertex.unwrap(),
            pixel,
            constants: constants.unwrap(),
            sampler: sampler.unwrap(),
            fonts: [
                font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 20.0)?,
                font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 17.0)?,
                font(DWRITE_FONT_WEIGHT_NORMAL, 14.5)?,
                font(DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.5)?,
                font(DWRITE_FONT_WEIGHT_NORMAL, 13.0)?,
            ],
            canvas,
            swapchain,
            _hold,
            device,
            context,
        })
    }

    /// Стекло в пять проходов: уменьшить экран, размыть вдоль и поперёк, положить панель, сверху — капли.
    pub(crate) unsafe fn draw(&mut self, frame: &Frame) -> Result<bool> {
        self.find_backdrop();
        let mut frame = *frame;
        frame.window = self.size.map(|v| v as f32);
        frame.screen = self.backdrop.as_ref().map_or([0.0; 2], |b| b.2);
        let c = &self.context;
        c.ClearState(); // Direct2D оставляет после себя своё состояние
        c.UpdateSubresource(&self.constants, 0, None, &raw const frame as _, 0, 0);
        c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        c.VSSetShader(&self.vertex, None);
        c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
        c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));

        let desktop = self.backdrop.as_ref().map(|b| &b.1);
        let [a, b] = &self.small;
        self.pass(0, [desktop, None, None], &a.target, a.size);
        self.pass(1, [Some(&a.view), None, None], &b.target, b.size);
        self.pass(2, [Some(&b.view), None, None], &a.target, a.size);
        let (dot, layer, readable) = &self.average;
        self.pass(5, [Some(&a.view), None, None], &layer.target, layer.size);
        c.CopyResource(readable, dot);
        self.pass(3, [desktop, Some(&a.view), Some(&self.ink.view)], &self.slab.target, self.size);
        self.pass(4, [Some(&self.slab.view), None, None], &self.screen, self.size);
        self.swapchain.Present(1, Default::default()).ok()?; // ждёт обновления монитора
        Ok(true)
    }

    /// Яркость фона, измеренная на прошлом кадре: он уже готов, и ждать видеокарту не нужно.
    pub(crate) unsafe fn brightness(&self) -> Result<f32> {
        let readable = &self.average.2;
        let mut map = D3D11_MAPPED_SUBRESOURCE::default();
        self.context.Map(readable, 0, D3D11_MAP_READ, 0, Some(&mut map))?;
        let value = *(map.pData as *const u8) as f32 / 255.0;
        self.context.Unmap(readable, 0);
        Ok(value)
    }

    pub(crate) unsafe fn pass(
        &self,
        shader: usize,
        from: [Option<&ID3D11ShaderResourceView>; 3],
        to: &ID3D11RenderTargetView,
        [w, h]: [u32; 2],
    ) {
        let c = &self.context;
        c.PSSetShaderResources(0, Some(&[None, None, None])); // нельзя рисовать туда, откуда читаем
        c.OMSetRenderTargets(Some(&[Some(to.clone())]), None);
        c.PSSetShaderResources(0, Some(&from.map(|v| v.cloned())));
        c.RSSetViewports(Some(&[D3D11_VIEWPORT {
            Width: w as f32,
            Height: h as f32,
            MaxDepth: 1.0,
            ..Default::default()
        }]));
        c.PSSetShader(&self.pixel[shader], None);
        c.Draw(3, 0);
    }

    /// Запись могла перезапуститься и завести новую текстуру — тогда подключаемся к ней.
    /// Пока новой нет, показываем прежнюю, чтобы стекло не моргало.
    pub(crate) unsafe fn find_backdrop(&mut self) {
        let Some((handle, w, h)) = *BACKDROP.lock().unwrap() else {
            return;
        };
        if self.backdrop.as_ref().is_some_and(|b| b.0 == handle) {
            return;
        }
        let mut texture: Option<ID3D11Texture2D> = None;
        let _ = self.device.OpenSharedResource(HANDLE(handle as _), &mut texture);
        let mut view = None;
        if let Some(texture) = texture {
            let _ = self.device.CreateShaderResourceView(&texture, None, Some(&mut view));
        }
        if let Some(view) = view {
            self.backdrop = Some((handle, view, [w as f32, h as f32]));
        }
    }

    /// Имя ролика: его дал пользователь или программа, и переводить его нельзя.
    pub(crate) unsafe fn raw(&self, ink: [f32; 3], name: &str, r: Rect) {
        self.canvas.text(ink, name, &self.fonts[Font::Label as usize], LEADING, r, 1.0);
    }

    pub(crate) unsafe fn text(
        &self,
        ink: [f32; 3],
        text: &str,
        font: Font,
        side: DWRITE_TEXT_ALIGNMENT,
        r: Rect,
        alpha: f32,
    ) {
        self.canvas.text(ink, &tr(text), &self.fonts[font as usize], side, r, alpha);
    }
}

pub(crate) unsafe fn layer(device: &ID3D11Device, size: [u32; 2]) -> Result<(ID3D11Texture2D, Layer)> {
    let (format, none) = (DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_RESOURCE_MISC_FLAG(0));
    let texture = texture(device, (size[0], size[1]), format, D3D11_BIND_SHADER_RESOURCE, none)?;
    let (mut view, mut target) = (None, None);
    device.CreateShaderResourceView(&texture, None, Some(&mut view))?;
    device.CreateRenderTargetView(&texture, None, Some(&mut target))?;
    Ok((texture, Layer { size, view: view.unwrap(), target: target.unwrap() }))
}

/// Компилятор HLSL входит в Windows, поэтому шейдер лежит в программе исходным текстом. Готовое запоминаем:
/// карточке уведомления ждать его каждый раз некогда.
pub(crate) unsafe fn compile(entry: PCSTR, model: PCSTR) -> Result<Vec<u8>> {
    const SOURCE: &str = include_str!("../glass.hlsl");
    static READY: Mutex<Vec<(Vec<u8>, Vec<u8>)>> = Mutex::new(vec![]);
    let name = entry.as_bytes().to_vec();
    if let Some((_, code)) = READY.lock().unwrap().iter().find(|(known, _)| *known == name) {
        return Ok(code.clone());
    }
    let bytes = |blob: &ID3DBlob| {
        std::slice::from_raw_parts(blob.GetBufferPointer() as *const u8, blob.GetBufferSize()).to_vec()
    };
    let (mut code, mut errors) = (None, None);
    let done = D3DCompile(
        SOURCE.as_ptr() as _,
        SOURCE.len(),
        PCSTR::null(),
        None,
        None,
        entry,
        model,
        0,
        0,
        &mut code,
        Some(&mut errors),
    );
    match (done, code) {
        (Ok(()), Some(code)) => {
            READY.lock().unwrap().push((name, bytes(&code)));
            Ok(bytes(&code))
        }
        (result, _) => {
            let why = errors.map(|e| String::from_utf8_lossy(&bytes(&e)).into_owned()).unwrap_or_default();
            Err(Error::new(result.err().map_or(E_FAIL, |e| e.code()), why))
        }
    }
}
