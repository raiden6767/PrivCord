// A NIP-77 client built on Doug Hoyte's reference C++ negentropy (MIT, https://github.com/hoytech/negentropy), an
// implementation written independently of the Rust crate the server uses. tests/nip77.rs drives it over stdin/stdout:
//   in:  "ITEM <created_at> <id hex>" lines, then "START"; later "IN <hex>" lines
//   out: "OUT <hex>" for each message to send, then "HAVE <id>" / "NEED <id>" lines and "DONE"
// Build: g++ -std=c++20 -O1 -I<negentropy>/cpp tests/support/neg_client.cpp -lcrypto -o neg_client
#include <iostream>
#include <sstream>
#include "negentropy.h"
#include "negentropy/storage/Vector.h"

static std::string unhex(const std::string &h) {
    std::string out;
    for (size_t i = 0; i + 1 < h.size(); i += 2) out.push_back(char(std::stoi(h.substr(i, 2), nullptr, 16)));
    return out;
}
static std::string tohex(const std::string &s) {
    static const char *d = "0123456789abcdef";
    std::string out;
    for (unsigned char c : s) { out.push_back(d[c >> 4]); out.push_back(d[c & 15]); }
    return out;
}

int main() {
    negentropy::storage::Vector store;
    std::string line;
    while (std::getline(std::cin, line)) {
        std::istringstream in(line);
        std::string cmd;
        in >> cmd;
        if (cmd == "ITEM") { uint64_t t; std::string id; in >> t >> id; store.insert(t, unhex(id)); }
        else if (cmd == "START") break;
    }
    store.seal();
    negentropy::Negentropy<negentropy::storage::Vector> ne(store, 0);
    std::cout << "OUT " << tohex(ne.initiate()) << std::endl;
    std::vector<std::string> have, need;
    while (std::getline(std::cin, line)) {
        std::istringstream in(line);
        std::string cmd, msg;
        in >> cmd >> msg;
        if (cmd != "IN") continue;
        auto next = ne.reconcile(unhex(msg), have, need);
        if (!next) break;
        std::cout << "OUT " << tohex(*next) << std::endl;
    }
    for (auto &i : have) std::cout << "HAVE " << tohex(i) << "\n";
    for (auto &i : need) std::cout << "NEED " << tohex(i) << "\n";
    std::cout << "DONE" << std::endl;
}
