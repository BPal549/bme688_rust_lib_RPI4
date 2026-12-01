use rppal::spi::{Bus, Mode, SlaveSelect, Spi};
use std::thread;
use std::time::Duration;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use chrono::Utc;

/// How many readings the history keeps (600 at 1 s interval = 10 min)
const MAX_HISTORY : usize = 600;

/// BME688 driver: owns the SPI device and the chip's calibration data
pub struct Bme688 {
    spi        : Spi,
    temp_calib : TempCalib,
    hum_calib  : HumCalib,
    press_calib : PressCalib,
    control_thread : u8,
}

/// One set of compensated sensor values
#[derive(Clone)]
pub struct Reading {
    pub temperature : f64,   // °C
    pub humidity    : f64,   // %RH
    pub pressure    : f64,   // hPa
    pub timediff    : f64    // s
}

impl Bme688 {
    /// Opens SPI, reads the factory calibration and configures the sensor
    pub fn new() -> Bme688 {
        let mut spi : Spi = Spi::new(Bus::Spi0, SlaveSelect::Ss0, 1_000_000, Mode::Mode0).unwrap();

        let temp_calib = read_temp_calib(&mut spi);   // page 0
        let hum_calib  = read_hum_calib(&mut spi);    // page 0
        let press_calib = read_press_calib(&mut spi); // page 0
        let control_thread = 0;

        write_spi_byte(&mut spi, &0x73, 0x10);   // page 1
        write_spi_byte(&mut spi, &0x72, 0x01);   // ctrl_hum: osrs_h = x1 (applied with the next ctrl_meas write)

        return Bme688 { spi, temp_calib, hum_calib, press_calib, control_thread };
    }

    pub fn read_all_values(&mut self) -> Reading {
        let raw_temp    = read_temp_bytes_raw(&mut self.spi);
        let temperature = temp_raw_to_val(raw_temp, &self.temp_calib);
        let raw_hum     = read_hum_bytes_raw(&mut self.spi);
        let humidity    = hum_raw_to_val(raw_hum, &self.hum_calib, temperature);
        let raw_press   = read_press_bytes_raw(&mut self.spi);
        let pressure    = press_raw_to_val(raw_press, &self.press_calib, temperature);
        let timediff    = 0.0;
        return Reading { temperature, humidity, pressure, timediff };
    }


    /// Moves the sensor into a background thread that measures every `wait_time_ms`
    /// and appends each reading to `history` (oldest dropped beyond MAX_HISTORY).
    pub fn start_meas_thread(mut self, wait_time_ms : u64, history : Arc<Mutex<VecDeque<Reading>>>) {
        //start time for timestamps
        let start_time = Utc::now().time();
        
        //start thread
        thread::Builder::new().name("measure_thread1".to_string()).spawn(move || {
            loop {
                let mut r = self.read_all_values();
                let end_time = Utc::now().time();
                let time_ms_raw = (end_time - start_time).num_milliseconds() as f64;
                r.timediff = time_ms_raw / 1000.0;
                println!("Temperature: {:.2} °C, Humidity: {:.2} %RH, Pressure: {:.2} hPa, Seconds: {:.2}", r.temperature, r.humidity, r.pressure, r.timediff);
                {
                    let mut h = history.lock().unwrap();   // lock only for the push
                    h.push_back(r);
                    if h.len() > MAX_HISTORY {
                        h.pop_front();
                    }
                }                                          // lock released here, not held during sleep
                std::thread::sleep(std::time::Duration::from_millis(wait_time_ms));
            }
        }).unwrap();
    }
}

pub fn test() {
    let mut sensor = Bme688::new();
    let r = sensor.read_all_values();
    println!("Temperature: {:.2} °C, Humidity: {:.2} %RH, Pressure: {:.2} hPa", r.temperature, r.humidity, r.pressure);
}

fn read_spi_byte(device : &Spi, addr : &u8) -> u8 {
    let mut read_buffer  : [u8; 2] = [0; 2];
    let mut write_buffer : [u8; 2] = [addr | 0x80, 0x00];
    let res : usize = device.transfer(& mut read_buffer, &write_buffer).unwrap();
    return read_buffer[1];
}

fn write_spi_byte(device : &mut Spi, addr : &u8, value : u8) {
    let write_buffer : [u8; 2] = [addr & 0x7F, value];   // & 0x7F clears bit 7 → write
    device.write(&write_buffer).unwrap();
}

/// Waits until the current forced measurement is finished.
/// Polls meas_status_0 (0x1D, page 1): bit 7 = new_data_0, set as soon as new results
/// are in the data registers. Writing ctrl_meas to start a measurement clears it again.
/// Gives up after 1 s so a broken sensor can't hang the program.
fn wait_for_new_data(device : &Spi) {
    let start = std::time::Instant::now();
    loop {
        let meas_status_0 = read_spi_byte(device, &0x1D);
        if meas_status_0 & 0x80 != 0 {
            return;                                  // new data available
        }
        if start.elapsed() > std::time::Duration::from_millis(1000) {
            println!("Timeout: no new data from sensor");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn read_temp_bytes_raw(device : &mut Spi) -> [u8; 3] {
    const TEMP_REGISTERS : [u8; 3] = [
        0x22, // temp_msb  -> temp_adc[19:12]
        0x23, // temp_lsb  -> temp_adc[11:4]
        0x24, // temp_xlsb -> temp_adc[3:0] in bits 7..4
    ];

    let mut temp_buffer : [u8; 3] = [0x00; 3];
    
    write_spi_byte(device, &0x73, 0x10);   // 0x10 = 0001 0000 → bit 4 = 1 → page 1
    write_spi_byte(device, &0x74, 0x21);   // start measurement
    wait_for_new_data(device);             // poll new_data_0 until the measurement is done
    for (id, addr) in TEMP_REGISTERS.iter().enumerate() {
        //println!("addr {addr}, id {id}");
        temp_buffer[id] = read_spi_byte(&device, addr);
    }

    return temp_buffer;
}

/// Factory calibration for temperature; unique per chip, stored in SPI page 0
pub struct TempCalib {
    par_t1 : u16,
    par_t2 : i16,
    par_t3 : i8,
}

fn read_temp_calib(device : &mut Spi) -> TempCalib {
    write_spi_byte(device, &0x73, 0x00);   // page 0
    let par_t1 = u16::from_le_bytes([read_spi_byte(device, &0x69), read_spi_byte(device, &0x6A)]);
    let par_t2 = i16::from_le_bytes([read_spi_byte(device, &0x0A), read_spi_byte(device, &0x0B)]);
    let par_t3 = read_spi_byte(device, &0x0C) as i8;
    return TempCalib { par_t1, par_t2, par_t3 };
}

/// Converts the 3 raw temperature bytes to °C (floating-point formula from the datasheet)
fn temp_raw_to_val(raw_temp : [u8; 3], calib : &TempCalib) -> f64 {
    let temp_adc = ((raw_temp[0] as u32) << 12 | (raw_temp[1] as u32) << 4 | (raw_temp[2] as u32) >> 4) as f64;
    let t1 = calib.par_t1 as f64;
    let t2 = calib.par_t2 as f64;
    let t3 = calib.par_t3 as f64;

    let var1 = (temp_adc / 16384.0 - t1 / 1024.0) * t2;
    let var2 = (temp_adc / 131072.0 - t1 / 8192.0).powi(2) * (t3 * 16.0);
    let t_fine = var1 + var2;
    return t_fine / 5120.0;
}

/// Factory calibration for humidity; unique per chip, stored in SPI page 0
pub struct HumCalib {
    par_h1 : u16,
    par_h2 : u16,
    par_h3 : i8,
    par_h4 : i8,
    par_h5 : i8,
    par_h6 : u8,
    par_h7 : i8,
}

fn read_hum_calib(device : &mut Spi) -> HumCalib {
    write_spi_byte(device, &0x73, 0x00);   // page 0
    let e1 = read_spi_byte(device, &0x61) as u16;
    let e2 = read_spi_byte(device, &0x62) as u16;   // shared: low nibble -> h1, high nibble -> h2
    let e3 = read_spi_byte(device, &0x63) as u16;
    let par_h1 = (e3 << 4) | (e2 & 0x0F);
    let par_h2 = (e1 << 4) | (e2 >> 4);
    let par_h3 = read_spi_byte(device, &0x64) as i8;
    let par_h4 = read_spi_byte(device, &0x65) as i8;
    let par_h5 = read_spi_byte(device, &0x66) as i8;
    let par_h6 = read_spi_byte(device, &0x67);
    let par_h7 = read_spi_byte(device, &0x68) as i8;
    return HumCalib { par_h1, par_h2, par_h3, par_h4, par_h5, par_h6, par_h7 };
}

fn read_hum_bytes_raw(device : &mut Spi) -> [u8; 2] {
    const HUM_REGISTERS : [u8; 2] = [
        0x25, // hum_msb -> hum_adc[15:8]
        0x26, // hum_lsb -> hum_adc[7:0]
    ];

    let mut hum_buffer : [u8; 2] = [0x00; 2];

    write_spi_byte(device, &0x73, 0x10);   // page 1
    write_spi_byte(device, &0x74, 0x21);   // ctrl_meas: osrs_t = x1, forced mode -> start measurement
    wait_for_new_data(device);             // poll new_data_0 until the measurement is done
    for (id, addr) in HUM_REGISTERS.iter().enumerate() {
        hum_buffer[id] = read_spi_byte(device, addr);
    }

    return hum_buffer;
}

/// Converts the 2 raw humidity bytes to %RH; needs the compensated temperature in °C
fn hum_raw_to_val(raw_hum : [u8; 2], calib : &HumCalib, temp_comp : f64) -> f64 {
    let hum_adc = u16::from_be_bytes(raw_hum) as f64;
    let h1 = calib.par_h1 as f64;
    let h2 = calib.par_h2 as f64;
    let h3 = calib.par_h3 as f64;
    let h4 = calib.par_h4 as f64;
    let h5 = calib.par_h5 as f64;
    let h6 = calib.par_h6 as f64;
    let h7 = calib.par_h7 as f64;

    let var1 = hum_adc - (h1 * 16.0 + (h3 / 2.0) * temp_comp);
    let var2 = var1 * ((h2 / 262144.0) * (1.0 + (h4 / 16384.0) * temp_comp + (h5 / 1048576.0) * temp_comp * temp_comp));
    let var3 = h6 / 16384.0;
    let var4 = h7 / 2097152.0;
    let hum_comp = var2 + (var3 + var4 * temp_comp) * var2 * var2;
    return hum_comp.clamp(0.0, 100.0);
}

/// Factory calibration for pressure; unique per chip, stored in SPI page 0
pub struct PressCalib {
    par_p1  : u16,
    par_p2  : i16,
    par_p3  : i8,
    par_p4  : i16,
    par_p5  : i16,
    par_p6  : i8,
    par_p7  : i8,
    par_p8  : i16,
    par_p9  : i16,
    par_p10 : u8,
}

fn read_press_calib(device : &mut Spi) -> PressCalib {
    write_spi_byte(device, &0x73, 0x00);   // page 0
    let par_p1  = u16::from_le_bytes([read_spi_byte(device, &0x0E), read_spi_byte(device, &0x0F)]);
    let par_p2  = i16::from_le_bytes([read_spi_byte(device, &0x10), read_spi_byte(device, &0x11)]);
    let par_p3  = read_spi_byte(device, &0x12) as i8;
    let par_p4  = i16::from_le_bytes([read_spi_byte(device, &0x14), read_spi_byte(device, &0x15)]);
    let par_p5  = i16::from_le_bytes([read_spi_byte(device, &0x16), read_spi_byte(device, &0x17)]);
    let par_p6  = read_spi_byte(device, &0x19) as i8;   // p6 and p7 are swapped in memory
    let par_p7  = read_spi_byte(device, &0x18) as i8;
    let par_p8  = i16::from_le_bytes([read_spi_byte(device, &0x1C), read_spi_byte(device, &0x1D)]);
    let par_p9  = i16::from_le_bytes([read_spi_byte(device, &0x1E), read_spi_byte(device, &0x1F)]);
    let par_p10 = read_spi_byte(device, &0x20);
    return PressCalib { par_p1, par_p2, par_p3, par_p4, par_p5, par_p6, par_p7, par_p8, par_p9, par_p10 };
}

fn read_press_bytes_raw(device : &mut Spi) -> [u8; 3] {
    const PRESS_REGISTERS : [u8; 3] = [
        0x1F, // press_msb  -> press_adc[19:12]
        0x20, // press_lsb  -> press_adc[11:4]
        0x21, // press_xlsb -> press_adc[3:0] in bits 7..4
    ];

    let mut press_buffer : [u8; 3] = [0x00; 3];

    write_spi_byte(device, &0x73, 0x10);   // page 1
    write_spi_byte(device, &0x74, 0x25);   // ctrl_meas: osrs_t = x1, osrs_p = x1, forced mode -> start measurement
    wait_for_new_data(device);             // poll new_data_0 until the measurement is done
    for (id, addr) in PRESS_REGISTERS.iter().enumerate() {
        press_buffer[id] = read_spi_byte(device, addr);
    }

    return press_buffer;
}

/// Converts the 3 raw pressure bytes to hPa; needs the compensated temperature in °C
fn press_raw_to_val(raw_press : [u8; 3], calib : &PressCalib, temp_comp : f64) -> f64 {
    let press_adc = ((raw_press[0] as u32) << 12 | (raw_press[1] as u32) << 4 | (raw_press[2] as u32) >> 4) as f64;
    let p1  = calib.par_p1  as f64;
    let p2  = calib.par_p2  as f64;
    let p3  = calib.par_p3  as f64;
    let p4  = calib.par_p4  as f64;
    let p5  = calib.par_p5  as f64;
    let p6  = calib.par_p6  as f64;
    let p7  = calib.par_p7  as f64;
    let p8  = calib.par_p8  as f64;
    let p9  = calib.par_p9  as f64;
    let p10 = calib.par_p10 as f64;

    let t_fine = temp_comp * 5120.0;   // inverse of temp = t_fine / 5120

    let mut var1 = t_fine / 2.0 - 64000.0;
    let mut var2 = var1 * var1 * (p6 / 131072.0);
    var2 = var2 + var1 * p5 * 2.0;
    var2 = var2 / 4.0 + p4 * 65536.0;
    var1 = (p3 * var1 * var1 / 16384.0 + p2 * var1) / 524288.0;
    var1 = (1.0 + var1 / 32768.0) * p1;
    if var1 == 0.0 {
        return 0.0;   // avoid division by zero (only with broken calibration)
    }

    let mut press_comp = 1048576.0 - press_adc;
    press_comp = (press_comp - var2 / 4096.0) * 6250.0 / var1;
    var1 = p9 * press_comp * press_comp / 2147483648.0;
    var2 = press_comp * (p8 / 32768.0);
    let var3 = (press_comp / 256.0).powi(3) * (p10 / 131072.0);
    press_comp = press_comp + (var1 + var2 + var3 + p7 * 128.0) / 16.0;

    return press_comp / 100.0;   // Pa -> hPa
}

//test function to test gas measurement
pub fn test_gas() {
    let mut sensor = Bme688::new();
    let r = sensor.read_all_values();
    println!("Temperature: {:.2} °C, Humidity: {:.2} %RH, Pressure: {:.2} hPa", r.temperature, r.humidity, r.pressure);

    // test_gas lives in the same module as Bme688, so it may access the private field `spi`.
    // `spi` is a mutable borrow of the sensor's SPI device; passing it on to the helper
    // functions reborrows it automatically (and coerces to &Spi for read_spi_byte).
    let spi = &mut sensor.spi;

    // =====================================================================================
    // 1) Read the heater calibration
    //    The heater is a tiny resistor on the chip. Which register value produces which
    //    temperature differs per chip, so Bosch stores calibration data:
    //      par_g1 (i8), par_g2 (i16), par_g3 (i8)   -> SPI page 0
    //      res_heat_range (2 bit), res_heat_val (i8) -> SPI page 1
    // =====================================================================================
    write_spi_byte(spi, &0x73, 0x00);                         // status: spi_mem_page = 0
    let par_g1 = read_spi_byte(spi, &0x6D) as i8;             // I2C 0xED
    let par_g2 = i16::from_le_bytes([read_spi_byte(spi, &0x6B),   // I2C 0xEB (LSB)
                                     read_spi_byte(spi, &0x6C)]); // I2C 0xEC (MSB)
    let par_g3 = read_spi_byte(spi, &0x6E) as i8;             // I2C 0xEE

    write_spi_byte(spi, &0x73, 0x10);                         // status: spi_mem_page = 1
    let res_heat_range = (read_spi_byte(spi, &0x02) & 0x30) >> 4; // bits 5..4 of reg 0x02
    let res_heat_val   = read_spi_byte(spi, &0x00) as i8;         // reg 0x00, signed

    // =====================================================================================
    // 2) Compute the heater register value for the target temperature
    //    Floating-point formula from the datasheet. It also needs the ambient temperature,
    //    because the heater has to heat "from room temperature up to the target".
    //    Typical targets for air quality are 300..320 °C. All registers below are in page 1,
    //    which is still selected.
    // =====================================================================================
    let target_temp : f64 = 300.0;          // °C, heater target
    let amb_temp    : f64 = r.temperature;  // °C, measured just above

    let var1 = (par_g1 as f64 / 16.0) + 49.0;
    let var2 = ((par_g2 as f64 / 32768.0) * 0.0005) + 0.00235;
    let var3 = par_g3 as f64 / 1024.0;
    let var4 = var1 * (1.0 + (var2 * target_temp));
    let var5 = var4 + (var3 * amb_temp);
    let res_heat_0 = (3.4 * ((var5 * (4.0 / (4.0 + res_heat_range as f64))
                                    * (1.0 / (1.0 + (res_heat_val as f64 * 0.002)))) - 25.0)) as u8;

    // res_heat_0 (0x5A): target heater resistance for heater profile 0
    write_spi_byte(spi, &0x5A, res_heat_0);

    // =====================================================================================
    // 3) Set the heating time for profile 0
    //    gas_wait_0 (0x64): the sensor heats this long before it measures, so the heater
    //    can reach the target temperature. The register is split:
    //      bits 7..6 = multiplier (00 = x1, 01 = x4, 10 = x16, 11 = x64)
    //      bits 5..0 = base value in ms (0..63)
    //    We want ~300 ms: 19 * 16 = 304 ms -> multiplier 10, value 010011
    //      0b10_010011 = 0x93
    // =====================================================================================
    let gas_wait_0 : u8 = 0b10_010011;
    write_spi_byte(spi, &0x64, gas_wait_0);

    // =====================================================================================
    // 4) Enable gas measurement and select heater profile 0
    //    ctrl_gas_1 (0x71):
    //      bit 5     = run_gas  -> must be 1, otherwise no gas measurement happens
    //                  (careful: on the BME680 this bit is bit 4, on the BME688 it is bit 5)
    //      bits 3..0 = nb_conv  -> which heater profile (0..9) forced mode uses; we use 0
    //    0b0010_0000 = 0x20
    // =====================================================================================
    let ctrl_gas_1 : u8 = 0b0010_0000;
    write_spi_byte(spi, &0x71, ctrl_gas_1);

    // =====================================================================================
    // 5) Start the measurement in forced mode
    //    ctrl_meas (0x74) = osrs_t (7..5) | osrs_p (4..2) | mode (1..0)
    //      001 001 01 = temp x1, pressure x1, forced mode = 0x25
    //    (ctrl_hum was already set in Bme688::new()). The sensor now measures T, P, H,
    //    then heats for gas_wait_0 and measures the gas resistance, then sleeps again.
    // =====================================================================================
    write_spi_byte(spi, &0x74, 0x25);

    // =====================================================================================
    // 6) Wait until the measurement is done
    //    Instead of a fixed sleep we poll meas_status_0 (0x1D):
    //      bit 7 = new_data_0 -> 1 as soon as new results are in the data registers
    //    With ~300 ms heating this takes ~320 ms; give up after 1 s.
    // =====================================================================================
    let start = std::time::Instant::now();
    loop {
        let meas_status_0 = read_spi_byte(spi, &0x1D);
        if meas_status_0 & 0x80 != 0 {
            break;                                   // new data available
        }
        if start.elapsed() > std::time::Duration::from_millis(1000) {
            println!("Gas measurement timed out");
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }

    // =====================================================================================
    // 7) Read the raw gas result
    //    gas_r_msb (0x2C): gas_adc[9:2]
    //    gas_r_lsb (0x2D): bits 7..6 = gas_adc[1:0]
    //                      bit 5     = gas_valid_r  (a gas measurement was actually done)
    //                      bit 4     = heat_stab_r  (heater reached the target temperature)
    //                      bits 3..0 = gas_range_r  (measurement range, needed for conversion)
    // =====================================================================================
    let gas_r_msb = read_spi_byte(spi, &0x2C);
    let gas_r_lsb = read_spi_byte(spi, &0x2D);

    let gas_adc   : u32  = ((gas_r_msb as u32) << 2) | ((gas_r_lsb as u32) >> 6);  // 10 bit
    let gas_range : u32  = (gas_r_lsb & 0x0F) as u32;
    let gas_valid : bool = gas_r_lsb & 0x20 != 0;
    let heat_stab : bool = gas_r_lsb & 0x10 != 0;

    println!("gas_adc {gas_adc}, gas_range {gas_range}, gas_valid {gas_valid}, heat_stab {heat_stab}");

    // =====================================================================================
    // 8) Convert to resistance in ohms (BME688 formula from the datasheet)
    //    High resistance = clean air, low resistance = more VOCs (alcohol, cooking, ...).
    //    It is a relative value, not a concentration. After the heater was off for a while,
    //    the value keeps rising for some measurements/minutes until it settles.
    // =====================================================================================
    if gas_valid && heat_stab {
        let var1 = (262144u32 >> gas_range) as f64;
        let var2 = 4096.0 + 3.0 * (gas_adc as f64 - 512.0);
        let gas_res = 1_000_000.0 * var1 / var2;
        println!("Gas resistance: {:.0} Ohm", gas_res);
    } else {
        println!("Gas result not usable (gas_valid {gas_valid}, heat_stab {heat_stab})");
    }

    // =====================================================================================
    // 9) Switch the gas measurement off again
    //    run_gas stays set in the sensor otherwise, and every later forced measurement from
    //    read_all_values() would heat for 300 ms, longer than its 50 ms sleep.
    // =====================================================================================
    write_spi_byte(spi, &0x71, 0x00);
}