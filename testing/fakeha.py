# Fake Home Assistant + ip-api: plug reads (cpu+gpu+45)/0.88 from the simulator's truth.
import http.server, sys, os, json
root = sys.argv[1]; port = int(sys.argv[2])
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path.startswith('/json/'):
            body = json.dumps({"status":"success","countryCode":"US","region":"FL","regionName":"Florida"})
        elif self.path.startswith('/api/states/'):
            if self.headers.get('Authorization') != 'Bearer testtoken':
                self.send_response(401); self.end_headers(); return
            cpu, gpu = map(float, open(os.path.join(root,'truth')).read().split())
            wall = (cpu + gpu + 45) / 0.88
            body = json.dumps({"entity_id":"sensor.pc_power","state":f"{wall:.1f}","attributes":{"unit_of_measurement":"W"}})
        else:
            self.send_response(404); self.end_headers(); return
        b = body.encode(); self.send_response(200)
        self.send_header('Content-Type','application/json'); self.send_header('Content-Length',str(len(b))); self.end_headers(); self.wfile.write(b)
    def log_message(self,*a): pass
http.server.ThreadingHTTPServer(('127.0.0.1', port), H).serve_forever()
