//! Что скачивает driver.rs: ссылки и контрольные суммы SHA-256.

/// Драйвер и его модули лежат в хранилище LibreHardwareMonitor. Версия закреплена, а файл сверяем: чужой не запустим.
// ponytail: новую версию PawnIO сами не ищем. Понадобится — поменять здесь ссылку и суммы.
pub const FROM: &str = "/LibreHardwareMonitor/LibreHardwareMonitor/ba9a4df0d5c0395bc993509d8bfc8520e393c3e2/";
pub const SETUP: (&str, &str) = (
    "LibreHardwareMonitor.Windows.Forms/Resources/PawnIO_setup.exe",
    "a3a46226c5e2824f4cdd42be0eecbabfc672c86f7889710f5ab1e6ad385b47a0",
);
pub const AMD: (&str, &str) = (
    "LibreHardwareMonitorLib/Resources/PawnIo/AMDFamily17.bin",
    "dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91",
);
pub const INTEL: (&str, &str) = (
    "LibreHardwareMonitorLib/Resources/PawnIo/IntelMSR.bin",
    "d6ed85d65ab17a22f813ef98207d6d537155ee2ded5976a21cb48413c9b92e5f",
);
