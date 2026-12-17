import Foundation
import IOBluetooth

class RFCOMMSender: NSObject, IOBluetoothRFCOMMChannelDelegate {
    let targetAddr: String
    let payload: Data
    var dev: IOBluetoothDevice?
    var channel: IOBluetoothRFCOMMChannel?
    var received = Data()
    var done = false

    init(addr: String, payload: Data) {
        self.targetAddr = addr
        self.payload = payload
    }

    func run(timeoutSec: Double = 25.0) {
        guard let d = IOBluetoothDevice(addressString: targetAddr) else {
            print("BT_DEV_CREATE_FAIL \(targetAddr)")
            return
        }
        self.dev = d
        let oc = d.openConnection(nil, withPageTimeout: 6000, authenticationRequired: false)
        if oc != kIOReturnSuccess {
            print("BT_CONN_FAIL addr=\(targetAddr) rc=\(oc)")
            return
        }
        var ch: IOBluetoothRFCOMMChannel?
        let status = d.openRFCOMMChannelAsync(&ch, withChannelID: 4, delegate: self)
        self.channel = ch
        guard status == kIOReturnSuccess else {
            print("BT_OPEN_FAIL addr=\(targetAddr) status=\(status)")
            d.closeConnection()
            return
        }
        let deadline = Date().addingTimeInterval(timeoutSec)
        while !done && Date() < deadline {
            RunLoop.current.run(mode: .default, before: Date().addingTimeInterval(0.05))
        }
        if !received.isEmpty {
            print("BT_REPLY addr=\(targetAddr) body=\(String(data: received, encoding: .utf8) ?? "<bin>")")
        } else {
            print("BT_NO_REPLY addr=\(targetAddr)")
        }
        channel?.close()
        d.closeConnection()
    }

    func rfcommChannelOpenComplete(_ rfcommChannel: IOBluetoothRFCOMMChannel!, status error: IOReturn) {
        guard error == kIOReturnSuccess else {
            print("BT_OPEN_ERR addr=\(targetAddr) err=\(error)")
            done = true
            return
        }
        payload.withUnsafeBytes { rawBuf in
            guard let ptr = rawBuf.baseAddress else { return }
            _ = rfcommChannel.writeAsync(UnsafeMutableRawPointer(mutating: ptr), length: UInt16(payload.count), refcon: nil)
        }
    }

    func rfcommChannelData(_ rfcommChannel: IOBluetoothRFCOMMChannel!, data dataPointer: UnsafeMutableRawPointer!, length dataLength: Int) {
        received.append(Data(bytes: dataPointer, count: dataLength))
        done = true
    }

    func rfcommChannelClosed(_ rfcommChannel: IOBluetoothRFCOMMChannel!) {
        done = true
    }
}

let args = CommandLine.arguments
let addr = args.count >= 2 ? args[1] : "18-CC-18-D3-47-BB"
let msg = args.count >= 3 ? args[2] : "{\"kind\":\"telemetry\",\"from\":\"macbook\"}"
RFCOMMSender(addr: addr, payload: msg.data(using: .utf8)!).run()
