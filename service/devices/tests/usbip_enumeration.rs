//! End-to-end test over TCP: acts as a USB/IP client (as usbip-win2 would)
//! against the server with the demo mouse, encoding requests by hand from
//! the protocol doc, so it checks the server against the spec rather than
//! against its own encoder.

#![allow(clippy::unwrap_used, clippy::expect_used)]

// =============================================================================
// Imports
// =============================================================================

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

use blueteeth_devices::demo_devices;
use blueteeth_devices::server::{DeviceHandle, Server};

// =============================================================================
// Client helpers
// =============================================================================

const READ_TIMEOUT: Duration = Duration::from_secs(5);

fn start_server() -> (SocketAddr, DeviceHandle) {
    let (address, _server, handle) = start_server_keeping_it();
    (address, handle)
}

/// As [`start_server`], also returning the server for adding and removing.
fn start_server_keeping_it() -> (SocketAddr, Server, DeviceHandle) {
    let server = Server::new();
    let handle = server
        .add_device(demo_devices::circle_mouse().unwrap())
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let serving = server.clone();
    thread::spawn(move || serving.serve(&listener));
    (address, server, handle)
}

fn connect(address: SocketAddr) -> TcpStream {
    let stream = TcpStream::connect(address).unwrap();
    stream.set_read_timeout(Some(READ_TIMEOUT)).unwrap();
    stream
}

fn read_bytes(stream: &mut TcpStream, count: usize) -> Vec<u8> {
    let mut buffer = vec![0u8; count];
    stream.read_exact(&mut buffer).unwrap();
    buffer
}

fn be_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn be_i32(bytes: &[u8], offset: usize) -> i32 {
    i32::from_be_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn import(address: SocketAddr, busid: &str) -> (TcpStream, Vec<u8>) {
    let mut stream = connect(address);
    let mut request = vec![0x01, 0x11, 0x80, 0x03, 0, 0, 0, 0];
    let mut busid_field = [0u8; 32];
    busid_field[..busid.len()].copy_from_slice(busid.as_bytes());
    request.extend_from_slice(&busid_field);
    stream.write_all(&request).unwrap();
    let header = read_bytes(&mut stream, 8);
    (stream, header)
}

fn submit(
    stream: &mut TcpStream,
    seqnum: u32,
    direction: u32,
    endpoint: u32,
    length: u32,
    setup: [u8; 8],
    data: &[u8],
) {
    let mut message = Vec::new();
    for value in [
        1,
        seqnum,
        0x0001_0001,
        direction,
        endpoint,
        0,
        length,
        0,
        0xFFFF_FFFF,
        0,
    ] {
        message.extend_from_slice(&u32::to_be_bytes(value));
    }
    message.extend_from_slice(&setup);
    message.extend_from_slice(data);
    stream.write_all(&message).unwrap();
}

/// Reads one RET_SUBMIT; returns (seqnum, status, data).
fn read_ret_submit(stream: &mut TcpStream, expect_data: bool) -> (u32, i32, Vec<u8>) {
    let header = read_bytes(stream, 48);
    assert_eq!(be_u32(&header, 0), 3, "expected RET_SUBMIT");
    let actual_length = be_u32(&header, 24) as usize;
    let data = if expect_data {
        read_bytes(stream, actual_length)
    } else {
        Vec::new()
    };
    (be_u32(&header, 4), be_i32(&header, 20), data)
}

fn get_descriptor(stream: &mut TcpStream, seqnum: u32, kind: u8, length: u16) -> Vec<u8> {
    let [len_lo, len_hi] = length.to_le_bytes();
    submit(
        stream,
        seqnum,
        1,
        0,
        u32::from(length),
        [0x80, 6, 0, kind, 0, 0, len_lo, len_hi],
        &[],
    );
    let (reply_seqnum, status, data) = read_ret_submit(stream, true);
    assert_eq!((reply_seqnum, status), (seqnum, 0));
    data
}

// =============================================================================
// Tests
// =============================================================================

#[test]
fn devlist_lists_the_demo_mouse() {
    let (address, _handle) = start_server();
    let mut stream = connect(address);
    stream
        .write_all(&[0x01, 0x11, 0x80, 0x05, 0, 0, 0, 0])
        .unwrap();

    let reply = read_bytes(&mut stream, 8 + 4 + 312 + 4);
    assert_eq!(&reply[..4], &[0x01, 0x11, 0x00, 0x05]);
    assert_eq!(be_u32(&reply, 8), 1, "one device");
    let block = &reply[12..];
    assert_eq!(&block[256..260], b"1-1\0");
    assert_eq!(
        &block[300..304],
        &[0x12, 0x09, 0x00, 0x01],
        "VID/PID 1209:0001"
    );
    assert_eq!(&block[312..315], &[3, 1, 2], "HID boot mouse interface");

    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).unwrap();
    assert!(rest.is_empty(), "server closes after OP_REP_DEVLIST");
}

#[test]
fn import_of_unknown_busid_is_refused() {
    let (address, _handle) = start_server();
    let (_stream, header) = import(address, "9-9");
    assert_eq!(header, vec![0x01, 0x11, 0x00, 0x03, 0, 0, 0, 4], "ST_NODEV");
}

#[test]
fn second_import_is_refused_while_attached() {
    let (address, handle) = start_server();
    let (mut first, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 0);
    read_bytes(&mut first, 312);
    assert!(handle.is_attached().unwrap());

    let (_second, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 2, "ST_DEV_BUSY");
}

#[test]
fn enumerate_configure_and_receive_reports() {
    let (address, handle) = start_server();
    let (mut stream, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 0, "import status OK");
    let device_block = read_bytes(&mut stream, 312);
    assert_eq!(&device_block[256..259], b"1-1");

    let device = get_descriptor(&mut stream, 1, 1, 18);
    assert_eq!(&device[8..12], &[0x09, 0x12, 0x01, 0x00]);

    let config_head = get_descriptor(&mut stream, 2, 2, 9);
    let total = u16::from_le_bytes([config_head[2], config_head[3]]);
    let config = get_descriptor(&mut stream, 3, 2, total);
    assert_eq!(config.len(), usize::from(total));

    submit(&mut stream, 4, 0, 0, 0, [0x00, 9, 1, 0, 0, 0, 0, 0], &[]);
    let (_, status, _) = read_ret_submit(&mut stream, false);
    assert_eq!(status, 0, "SET_CONFIGURATION");

    submit(
        &mut stream,
        5,
        1,
        0,
        255,
        [0x81, 6, 0, 0x22, 0, 0, 255, 0],
        &[],
    );
    let (_, status, report_descriptor) = read_ret_submit(&mut stream, true);
    assert_eq!(status, 0);
    assert_eq!(report_descriptor.len(), 52);

    submit(&mut stream, 6, 1, 1, 4, [0; 8], &[]);
    handle.send_input(1, vec![0, 5, 0xFB, 0]).unwrap();
    let (seqnum, status, report) = read_ret_submit(&mut stream, true);
    assert_eq!((seqnum, status, report), (6, 0, vec![0, 5, 0xFB, 0]));
}

#[test]
fn unlinking_a_pending_urb_gets_econnreset_and_no_completion() {
    let (address, handle) = start_server();
    let (mut stream, _) = import(address, "1-1");
    read_bytes(&mut stream, 312);

    submit(&mut stream, 10, 1, 1, 4, [0; 8], &[]);
    let mut unlink = Vec::new();
    for value in [2, 11, 0x0001_0001, 0, 0, 10] {
        unlink.extend_from_slice(&u32::to_be_bytes(value));
    }
    unlink.resize(48, 0);
    stream.write_all(&unlink).unwrap();

    let reply = read_bytes(&mut stream, 48);
    assert_eq!(be_u32(&reply, 0), 4, "RET_UNLINK");
    assert_eq!(be_u32(&reply, 4), 11);
    assert_eq!(be_i32(&reply, 20), -104, "-ECONNRESET");

    // The report must wait for a new URB rather than completing seqnum 10.
    handle.send_input(1, vec![0, 1, 1, 0]).unwrap();
    submit(&mut stream, 12, 1, 1, 4, [0; 8], &[]);
    let (seqnum, _, report) = read_ret_submit(&mut stream, true);
    assert_eq!((seqnum, report), (12, vec![0, 1, 1, 0]));
}

#[test]
fn detach_frees_the_device_for_the_next_client() {
    let (address, handle) = start_server();
    let (stream, _) = import(address, "1-1");
    drop(stream);
    for _ in 0..50 {
        if !handle.is_attached().unwrap() {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let (_stream, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 0, "re-import after detach succeeds");
}

#[test]
fn removing_a_device_unplugs_it_and_numbers_are_not_reused() {
    let (address, server, handle) = start_server_keeping_it();
    let (mut stream, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 0);
    read_bytes(&mut stream, 312);

    server.remove_device(&handle).unwrap();
    let mut rest = Vec::new();
    stream.read_to_end(&mut rest).unwrap(); // the server closed it
    assert!(!handle.is_attached().unwrap());
    handle.send_input(1, vec![0, 1, 1, 0]).unwrap(); // ignored, no error

    let (_stream, header) = import(address, "1-1");
    assert_eq!(be_u32(&header, 4), 4, "ST_NODEV once removed");

    let added = server
        .add_device(demo_devices::circle_mouse().unwrap())
        .unwrap();
    assert_eq!(added.busid(), "1-2");
}
